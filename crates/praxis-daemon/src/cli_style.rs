//! Restrained ANSI styling for human-facing CLI output.
//!
//! Colors are gated independently per stream (`stdout` / `stderr`), disabled
//! when `NO_COLOR` is set to a non-empty value or `TERM=dumb`, and never mixed
//! into shared `rpc::format` strings, JSON/JSONL, raw logs, proxy, or ACP.

use std::io::{self, IsTerminal};
use unicode_width::UnicodeWidthStr;

/// Return whether ANSI color should be emitted for a stream.
pub fn supports_color(is_tty: bool) -> bool {
    is_tty
        && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
        && !std::env::var("TERM").is_ok_and(|t| t == "dumb")
}

/// Clap `--help` / usage color scheme (auto-gated by clap per output stream).
pub fn clap_styles() -> clap::builder::Styles {
    use clap::builder::styling::{AnsiColor, Effects, Styles};
    Styles::styled()
        .header(AnsiColor::Cyan.on_default() | Effects::BOLD)
        .usage(AnsiColor::Cyan.on_default() | Effects::BOLD)
        .literal(AnsiColor::Cyan.on_default() | Effects::BOLD)
        .placeholder(AnsiColor::Blue.on_default())
        .valid(AnsiColor::Green.on_default())
        .invalid(AnsiColor::Red.on_default() | Effects::BOLD)
        .error(AnsiColor::Red.on_default() | Effects::BOLD)
}

#[derive(Clone, Copy, Debug)]
pub struct Style {
    enabled: bool,
}

impl Style {
    pub fn stdout() -> Self {
        Self {
            enabled: supports_color(io::stdout().is_terminal()),
        }
    }

    pub fn stderr() -> Self {
        Self {
            enabled: supports_color(io::stderr().is_terminal()),
        }
    }

    pub const fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    pub const fn enabled(self) -> bool {
        self.enabled
    }

    fn paint(self, code: &str, text: &str) -> String {
        if !self.enabled || text.is_empty() {
            text.to_owned()
        } else {
            format!("\x1b[{code}m{text}\x1b[0m")
        }
    }

    pub fn bold(self, text: &str) -> String {
        self.paint("1", text)
    }

    pub fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }

    pub fn accent(self, text: &str) -> String {
        self.paint("36", text)
    }

    pub fn accent_bold(self, text: &str) -> String {
        self.paint("1;36", text)
    }

    pub fn ok(self, text: &str) -> String {
        self.paint("32", text)
    }

    pub fn ok_bold(self, text: &str) -> String {
        self.paint("1;32", text)
    }

    pub fn warn(self, text: &str) -> String {
        self.paint("33", text)
    }

    pub fn warn_bold(self, text: &str) -> String {
        self.paint("1;33", text)
    }

    pub fn error(self, text: &str) -> String {
        self.paint("31", text)
    }

    pub fn error_bold(self, text: &str) -> String {
        self.paint("1;31", text)
    }

    pub fn match_highlight(self, text: &str) -> String {
        self.paint("1;30;43", text)
    }

    pub fn status(self, word: &str) -> String {
        match word.trim().to_ascii_lowercase().as_str() {
            "running" | "ok" | "enabled" | "trusted" | "done" | "completed" | "succeeded"
            | "active" | "true" | "started" => self.ok(word),
            "waiting" | "warn" | "pending" | "queued" | "paused" | "changed" | "unset"
            | "not running" | "stopped" => self.warn(word),
            "fail" | "failed" | "error" | "exited" | "cancelled" | "canceled" | "untrusted"
            | "false" => self.error_bold(word),
            "idle" | "disabled" | "none" | "unknown" => self.dim(word),
            _ => word.to_owned(),
        }
    }
}

/// Pad `text` on the right to `width` terminal columns using visible width.
pub fn pad_visible(text: &str, width: usize) -> String {
    let cur = UnicodeWidthStr::width(text);
    if cur >= width {
        text.to_owned()
    } else {
        format!("{text}{}", " ".repeat(width - cur))
    }
}

pub type TableCell = (String, fn(Style, &str) -> String);

/// Format columns aligned by visible width before applying per-cell styles.
pub fn table_lines(headers: &[&str], rows: &[Vec<TableCell>], s: Style) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| UnicodeWidthStr::width(*h)).collect();
    for row in rows {
        for (i, (val, _)) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(UnicodeWidthStr::width(val.as_str()));
            }
        }
    }
    let last = widths.len().saturating_sub(1);
    let mut out = String::new();
    if !headers.is_empty() {
        for (i, header) in headers.iter().enumerate() {
            if i > 0 {
                out.push_str("  ");
            }
            let padded = if i == last {
                (*header).to_owned()
            } else {
                pad_visible(header, widths[i])
            };
            out.push_str(&s.bold(&padded));
        }
        out.push('\n');
    }
    for (r_idx, row) in rows.iter().enumerate() {
        if r_idx > 0 {
            out.push('\n');
        }
        for (i, (val, styler)) in row.iter().enumerate() {
            if i > 0 {
                out.push_str("  ");
            }
            let styled = styler(s, val);
            out.push_str(&styled);
            if i < last {
                let pad = widths[i].saturating_sub(UnicodeWidthStr::width(val.as_str()));
                if pad > 0 {
                    out.push_str(&" ".repeat(pad));
                }
            }
        }
    }
    out
}

pub fn plain_cell(_: Style, text: &str) -> String {
    text.to_owned()
}

pub fn accent_cell(s: Style, text: &str) -> String {
    s.accent(text)
}

pub fn dim_cell(s: Style, text: &str) -> String {
    s.dim(text)
}

pub fn status_cell(s: Style, text: &str) -> String {
    s.status(text)
}

/// Format the TUI exit notice: optional single busy notice, prominent header,
/// and a standalone unescaped copy-pasteable resume command line.
pub fn format_resume_exit(busy: bool, command: Option<&str>, s: Style) -> Option<String> {
    let mut lines = Vec::new();
    if busy {
        lines.push(s.warn("turn continues in background"));
    }
    if let Some(cmd) = command {
        lines.push(s.accent_bold("继续会话"));
        lines.push(cmd.to_owned());
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub fn style_doctor(report: &str, s: Style) -> String {
    if !s.enabled {
        return report.to_owned();
    }
    report
        .lines()
        .enumerate()
        .map(|(i, line)| {
            if i == 0 {
                return s.bold(line);
            }
            if let Some(rest) = line.strip_prefix("ok  ") {
                format!("{}{}", s.ok("ok  "), style_check_tail(rest, s))
            } else if let Some(rest) = line.strip_prefix("warn") {
                format!("{}{}", s.warn("warn"), style_check_tail(rest, s))
            } else if let Some(rest) = line.strip_prefix("FAIL") {
                format!("{}{}", s.error_bold("FAIL"), style_check_tail(rest, s))
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn style_check_tail(rest: &str, s: Style) -> String {
    let trimmed = rest.strip_prefix(' ').unwrap_or(rest);
    if let Some((name, detail)) = trimmed.split_once(": ") {
        let sep = if rest.starts_with(' ') { " " } else { "" };
        format!("{sep}{}: {detail}", s.accent(name))
    } else {
        rest.to_owned()
    }
}

pub fn style_daemon_manage(report: &str, s: Style) -> String {
    if !s.enabled {
        return report.to_owned();
    }
    report
        .lines()
        .enumerate()
        .map(|(idx, line)| {
            if idx == 0 {
                if let Some(rest) = line.strip_prefix("started ") {
                    return format!("{} {}", s.ok_bold("started"), style_kv_tokens(rest, s));
                }
                if let Some(rest) = line.strip_prefix("running ") {
                    return format!("{} {}", s.ok_bold("running"), style_kv_tokens(rest, s));
                }
                if let Some(rest) = line.strip_prefix("daemon listening") {
                    return format!("{}{}", s.ok_bold("daemon listening"), rest);
                }
                if line == "daemon stopped" {
                    return s.ok_bold(line);
                }
                if line == "daemon is not running" {
                    return s.warn_bold(line);
                }
                return s.bold(line);
            }
            if let Some(body) = line.strip_prefix("  ")
                && let Some(key_end) = body.find(' ')
            {
                let key = &body[..key_end];
                let after_key = &body[key_end..];
                let val_start = after_key
                    .find(|c: char| !c.is_ascii_whitespace())
                    .unwrap_or(after_key.len());
                let pad = &after_key[..val_start];
                let val = &after_key[val_start..];
                let styled_key = match key {
                    "replaced" | "stopped" => s.warn(key),
                    _ => s.dim(key),
                };
                let styled_val = match key {
                    "replaced" | "stopped" => style_kv_tokens(val, s),
                    "build" | "pid" => s.accent(val),
                    "bridges" if val == "none" => s.dim(val),
                    "bridges" => style_bridge_summary(val, s),
                    "socket" | "log" | "config" => s.dim(val),
                    _ => val.to_owned(),
                };
                return format!("  {styled_key}{pad}{styled_val}");
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn style_kv_tokens(rest: &str, s: Style) -> String {
    rest.split(' ')
        .map(|tok| {
            if let Some((k, v)) = tok.split_once('=') {
                let styled_v = match k {
                    "pid" | "build" => s.accent(v),
                    "build_match" if v == "true" => s.ok(v),
                    "build_match" => s.warn_bold(v),
                    "active" if v != "0" => s.warn(v),
                    _ => v.to_owned(),
                };
                format!("{}={styled_v}", s.dim(k))
            } else {
                tok.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn style_bridge_summary(val: &str, s: Style) -> String {
    val.split(", ")
        .map(|entry| {
            if let Some((name, rest)) = entry.split_once(" (") {
                let rest_styled = if let Some(after) = rest.strip_prefix("running") {
                    format!("{}{after}", s.ok("running"))
                } else if let Some(after) = rest.strip_prefix("failed") {
                    format!("{}{after}", s.error_bold("failed"))
                } else if let Some(after) = rest.strip_prefix("exited") {
                    format!("{}{after}", s.error("exited"))
                } else {
                    rest.to_owned()
                };
                format!("{} ({rest_styled}", s.accent(name))
            } else {
                entry.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Highlight a single log line for interactive terminal display.
///
/// Styles structured tracing prefixes (`<timestamp> <LEVEL> <target>: <msg>`)
/// and common bridge/stderr level prefixes without mutating arbitrary payload
/// text or adding ANSI codes when `s` is disabled.
pub fn style_log_line(line: &str, s: Style) -> String {
    style_log_line_with_highlights(line, s, &[])
}

/// Like [`style_log_line`], additionally highlighting case-insensitive matches
/// of any non-empty `highlights` terms (e.g. from `praxis log --grep`).
pub fn style_log_line_with_highlights(line: &str, s: Style, highlights: &[String]) -> String {
    if !s.enabled || line.is_empty() {
        return line.to_owned();
    }
    if let Some(styled) = style_tracing_log_line(line, s, highlights) {
        return styled;
    }
    if let Some(styled) = style_prefixed_log_line(line, s, highlights) {
        return styled;
    }
    highlight_matches(line, highlights, s, None)
}

fn style_level_token(level: &str, s: Style) -> Option<String> {
    match level {
        "ERROR" => Some(s.error_bold(level)),
        "WARN" => Some(s.warn_bold(level)),
        "INFO" => Some(s.ok(level)),
        "DEBUG" => Some(s.accent(level)),
        "TRACE" => Some(s.dim(level)),
        _ => None,
    }
}

fn highlight_matches(text: &str, needles: &[String], s: Style, base_code: Option<&str>) -> String {
    let terms: Vec<Vec<char>> = needles
        .iter()
        .map(|n| n.trim().to_lowercase().chars().collect::<Vec<_>>())
        .filter(|t| !t.is_empty())
        .collect();
    let paint_base = |seg: &str| match base_code {
        Some(code) => s.paint(code, seg),
        None => seg.to_owned(),
    };
    if terms.is_empty() || text.is_empty() {
        return paint_base(text);
    }
    // Map each lowercase char back to its source byte span so Unicode case
    // folding (including multi-char expansions) stays on valid UTF-8 boundaries.
    let mut lower_chars: Vec<char> = Vec::with_capacity(text.len());
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (start, ch) in text.char_indices() {
        let end = start + ch.len_utf8();
        for lch in ch.to_lowercase() {
            lower_chars.push(lch);
            spans.push((start, end));
        }
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for term in &terms {
        let len = term.len();
        if len > lower_chars.len() {
            continue;
        }
        let mut i = 0;
        while i + len <= lower_chars.len() {
            if lower_chars[i..i + len] == term[..] {
                ranges.push((spans[i].0, spans[i + len - 1].1));
                i += len;
            } else {
                i += 1;
            }
        }
    }
    if ranges.is_empty() {
        return paint_base(text);
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    let mut out = String::with_capacity(text.len() + merged.len() * 16);
    let mut cursor = 0;
    for (start, end) in merged {
        if start > cursor {
            out.push_str(&paint_base(&text[cursor..start]));
        }
        out.push_str(&s.match_highlight(&text[start..end]));
        cursor = end;
    }
    if cursor < text.len() {
        out.push_str(&paint_base(&text[cursor..]));
    }
    out
}

fn style_tracing_log_line(line: &str, s: Style, highlights: &[String]) -> Option<String> {
    // Match `<YYYY-...><spaces><LEVEL><spaces><target>: <message>`
    let ts_end = line.find(|c: char| c.is_ascii_whitespace())?;
    let ts = &line[..ts_end];
    if ts.len() < 10 || !ts.bytes().take(4).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let after_ts = &line[ts_end..];
    let lvl_rel = after_ts.find(|c: char| !c.is_ascii_whitespace())?;
    let ws1 = &after_ts[..lvl_rel];
    let from_lvl = &after_ts[lvl_rel..];
    let lvl_end = from_lvl
        .find(|c: char| c.is_ascii_whitespace())
        .unwrap_or(from_lvl.len());
    let lvl = &from_lvl[..lvl_end];
    let styled_lvl = style_level_token(lvl, s)?;
    let rest = &from_lvl[lvl_end..];
    let msg_code = (lvl == "ERROR").then_some("31");

    let styled_rest = if let Some(target_rel) = rest.find(|c: char| !c.is_ascii_whitespace()) {
        let ws2 = &rest[..target_rel];
        let after_ws2 = &rest[target_rel..];
        if let Some(colon) = after_ws2.find(": ")
            && !after_ws2[..colon].contains(char::is_whitespace)
        {
            let target = &after_ws2[..colon];
            let msg = &after_ws2[colon + 2..];
            let styled_target = highlight_matches(target, highlights, s, Some("36"));
            let styled_msg = highlight_matches(msg, highlights, s, msg_code);
            format!("{ws2}{styled_target}{} {styled_msg}", s.dim(":"))
        } else {
            format!(
                "{ws2}{}",
                highlight_matches(after_ws2, highlights, s, msg_code)
            )
        }
    } else {
        rest.to_owned()
    };

    Some(format!("{}{ws1}{styled_lvl}{styled_rest}", s.dim(ts)))
}

fn style_prefixed_log_line(line: &str, s: Style, highlights: &[String]) -> Option<String> {
    for (prefix, styled) in [
        ("[ERROR]", s.error_bold("[ERROR]")),
        ("[WARN]", s.warn_bold("[WARN]")),
        ("[INFO]", s.ok("[INFO]")),
        ("[DEBUG]", s.accent("[DEBUG]")),
        ("ERROR:", s.error_bold("ERROR:")),
        ("WARN:", s.warn_bold("WARN:")),
        ("error:", s.error_bold("error:")),
        ("warning:", s.warn_bold("warning:")),
    ] {
        if let Some(rest) = line.strip_prefix(prefix) {
            let styled_rest = highlight_matches(rest, highlights, s, None);
            return Some(format!("{styled}{styled_rest}"));
        }
    }
    None
}

pub fn style_daemon_status(report: &str, s: Style) -> String {
    if !s.enabled {
        return report.to_owned();
    }
    let mut in_usage = false;
    let mut in_bridges = false;
    let mut in_sessions = false;
    let mut header_styled = false;
    report
        .lines()
        .map(|line| {
            let trimmed = line.trim();
            if let Some(rest) = line.strip_prefix("daemon running") {
                let mut out = s.ok_bold("daemon running");
                if rest.contains("build_match false") {
                    out.push_str(&rest.replace("build_match false", &s.warn("build_match false")));
                } else if rest.contains("build_match true") {
                    out.push_str(&rest.replace("build_match true", &s.ok("build_match true")));
                } else {
                    out.push_str(rest);
                }
                return out;
            }
            if matches!(
                trimmed,
                "process" | "sessions" | "bridges" | "logs" | "usage"
            ) && !line.starts_with(' ')
            {
                in_usage = trimmed == "usage";
                in_bridges = trimmed == "bridges";
                in_sessions = trimmed == "sessions";
                header_styled = false;
                return s.bold(line);
            }
            if in_usage && !header_styled && line.contains("Window") {
                header_styled = true;
                return style_table_header_cells(line, s);
            }
            if in_sessions
                && line.starts_with("  ")
                && !line.starts_with("  workspaces ")
                && let Some((id_part, rest)) = line[2..].split_once(" · ")
            {
                let colored_rest = if let Some(after) = rest.strip_prefix("running") {
                    format!("{}{after}", s.ok("running"))
                } else if let Some(after) = rest.strip_prefix("idle") {
                    format!("{}{after}", s.dim("idle"))
                } else {
                    rest.to_owned()
                };
                return format!("  {} · {colored_rest}", s.accent(id_part));
            }
            if in_bridges
                && line.starts_with("  ")
                && !line.starts_with("  total ")
                && let Some((name, rest)) = line[2..].split_once(" · ")
            {
                let colored_rest = if let Some(after) = rest.strip_prefix("running") {
                    format!("{}{after}", s.ok("running"))
                } else if let Some(after) = rest.strip_prefix("failed") {
                    format!("{}{after}", s.error_bold("failed"))
                } else if let Some(after) = rest.strip_prefix("exited") {
                    format!("{}{after}", s.error("exited"))
                } else {
                    rest.to_owned()
                };
                return format!("  {} · {colored_rest}", s.accent(name));
            }
            if line.starts_with("started ")
                || line.starts_with("  files ")
                || line.starts_with("  file ")
            {
                return s.dim(line);
            }
            if line.starts_with("  events ") {
                return line
                    .replace("error=", &s.error("error="))
                    .replace("warn=", &s.warn("warn="));
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Bold each cell inside a pre-aligned `comfy-table` header row without changing column widths.
fn style_table_header_cells(line: &str, s: Style) -> String {
    let mut out = String::with_capacity(line.len() + 64);
    for seg in line.split_inclusive(['│', '┆']) {
        let (part, sep) = match seg.strip_suffix(['│', '┆']) {
            Some(prefix) => (prefix, &seg[prefix.len()..]),
            None => (seg, ""),
        };
        let trimmed = part.trim();
        if trimmed.is_empty() {
            out.push_str(part);
        } else if let Some(pos) = part.find(trimmed) {
            out.push_str(&part[..pos]);
            out.push_str(&s.bold(trimmed));
            out.push_str(&part[pos + trimmed.len()..]);
        } else {
            out.push_str(part);
        }
        out.push_str(sep);
    }
    out
}

pub fn style_session_show(report: &str, s: Style) -> String {
    if !s.enabled {
        return report.to_owned();
    }
    report
        .lines()
        .map(|line| {
            if let Some(id) = line.strip_prefix("session ") {
                format!("{} {}", s.bold("session"), s.accent(id))
            } else if let Some(ws) = line.strip_prefix("workspace ") {
                format!("{} {ws}", s.bold("workspace"))
            } else if let Some(rest) = line.strip_prefix("model ") {
                format!("{} {rest}", s.bold("model"))
            } else if let Some(rest) = line.strip_prefix("seq ") {
                format!("{} {rest}", s.dim("seq"))
            } else if let Some(rest) = line.strip_prefix("last turn ") {
                let colored = if let Some((tid, tail)) = rest.split_once(" (")
                    && let Some(state) = tail.strip_suffix(')')
                {
                    format!("{} ({})", s.accent(tid), s.status(state))
                } else {
                    s.status(rest)
                };
                format!("{} {colored}", s.bold("last turn"))
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn style_usage(report: &str, s: Style) -> String {
    if !s.enabled {
        return report.to_owned();
    }
    report
        .lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix("context ") {
                format!("{} {}", s.bold("context"), s.dim(rest))
            } else if let Some(rest) = line.strip_prefix("usage · ") {
                format!("{} {rest}", s.accent_bold("usage ·"))
            } else if let Some(rest) = line.strip_prefix("request ") {
                if let Some((id, tail)) = rest.split_once(" · ") {
                    format!("{} {} · {}", s.dim("request"), s.accent(id), s.dim(tail))
                } else {
                    line.to_owned()
                }
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn style_context(report: &str, s: Style) -> String {
    if !s.enabled {
        return report.to_owned();
    }
    report
        .lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix("context ") {
                format!("{} {rest}", s.bold("context"))
            } else if let Some(rest) = line.strip_prefix("pinned seq ") {
                if let Some((seq, body)) = rest.split_once(": ") {
                    format!("{} {}: {body}", s.bold("pinned seq"), s.accent(seq))
                } else {
                    line.to_owned()
                }
            } else {
                s.dim(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn style_goal(report: &str, s: Style) -> String {
    if !s.enabled {
        return report.to_owned();
    }
    if report == "no goal" {
        return s.dim(report);
    }
    report
        .lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix("goal ") {
                format!("{} {rest}", s.bold("goal"))
            } else if let Some(rest) = line.strip_prefix("check ") {
                format!("{} {rest}", s.bold("check"))
            } else if let Some(rest) = line.strip_prefix("done ") {
                format!("{} {rest}", s.ok_bold("done"))
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn artifact_table(items: &[crate::rpc::types::ArtifactInfo], s: Style) -> String {
    if items.is_empty() {
        return s.dim("暂无产物");
    }
    let rows: Vec<Vec<TableCell>> = items
        .iter()
        .map(|item| {
            let origin = format!(
                "session={} turn={}",
                item.session_id,
                item.turn_id.as_deref().unwrap_or("-")
            );
            vec![
                (item.id.clone(), accent_cell as fn(Style, &str) -> String),
                (
                    crate::refine::visible(item.name.as_deref().unwrap_or("-")),
                    plain_cell,
                ),
                (
                    crate::refine::visible(item.mime.as_deref().unwrap_or("-")),
                    dim_cell,
                ),
                (format!("{} B", item.size), dim_cell),
                (origin, dim_cell),
            ]
        })
        .collect();
    table_lines(&["ID", "NAME", "MIME", "SIZE", "ORIGIN"], &rows, s)
}

pub fn style_search_hit(hit: &crate::rpc::types::SearchHit, s: Style) -> String {
    let badge = match hit.kind.as_str() {
        "question" => s.accent("question"),
        "answer" => s.ok("answer"),
        "report" => s.accent_bold("report"),
        "error" => s.error_bold("error"),
        other => other.to_owned(),
    };
    let who = match hit.name.as_deref() {
        Some(name) if !name.is_empty() => format!("{name} ({})", hit.session_id),
        _ => hit.session_id.clone(),
    };
    let score = hit
        .score
        .map(|v| format!(" {}", s.dim(&format!("score={v:.2}"))))
        .unwrap_or_default();
    let header = format!(
        "{badge} {} {} {}{score}",
        s.accent(&who),
        s.dim(&format!("seq={}", hit.seq)),
        s.dim(&hit.at),
    );
    let snippet = render_match_ranges(&hit.snippet, &hit.match_ranges, s);
    let body = snippet.replace('\n', "\n  ");
    format!("{header}\n  {body}")
}

fn render_match_ranges(text: &str, ranges: &[(usize, usize)], s: Style) -> String {
    if !s.enabled || ranges.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + ranges.len() * 16);
    let mut cursor = 0;
    for &(start, end) in ranges {
        if start < cursor || start > end || end > text.len() {
            continue;
        }
        let (Some(prefix), Some(matched)) = (text.get(cursor..start), text.get(start..end)) else {
            continue;
        };
        out.push_str(prefix);
        out.push_str(&s.match_highlight(matched));
        cursor = end;
    }
    if let Some(tail) = text.get(cursor..) {
        out.push_str(tail);
    }
    out
}

pub fn style_history_window(
    win: &crate::rpc::types::SessionHistoryAroundResult,
    s: Style,
) -> String {
    let mut lines = Vec::with_capacity(win.events.len() + 3);
    lines.push(format!(
        "{} {} · {} {}",
        s.bold("session"),
        s.accent(&win.session_id),
        s.dim("around seq"),
        s.accent_bold(&win.center_seq.to_string()),
    ));
    for link in &win.links {
        lines.push(format!("  {} → #{} {}", link.relation, link.seq, link.kind));
    }
    if win.before_truncated {
        lines.push(s.dim("  … earlier events truncated"));
    }
    for ev in &win.events {
        let is_center = ev.seq == win.center_seq;
        let marker = if is_center {
            s.accent_bold("▶")
        } else {
            " ".to_owned()
        };
        let kind = match ev.kind.as_str() {
            "user_message" => s.accent(&ev.kind),
            "turn_finished" => s.ok(&ev.kind),
            "agent_report" => s.accent_bold(&ev.kind),
            "turn_failed" | "execution_finished" if ev.payload.get("error").is_some() => {
                s.error_bold(&ev.kind)
            }
            _ => s.dim(&ev.kind),
        };
        let summary = event_summary(&ev.payload);
        let text = if is_center { s.bold(&summary) } else { summary };
        lines.push(format!(
            "{marker} {} {} {kind}: {text}",
            s.dim(&format!("seq={}", ev.seq)),
            s.dim(&ev.at),
        ));
    }
    if win.after_truncated {
        lines.push(s.dim("  … later events truncated"));
    }
    lines.join("\n")
}

fn event_summary(payload: &serde_json::Value) -> String {
    let raw = payload
        .get("content")
        .or_else(|| payload.get("text"))
        .or_else(|| payload.get("summary"))
        .or_else(|| payload.get("reason"))
        .or_else(|| payload.get("error"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| payload.to_string());
    let flat = raw.replace(['\r', '\n'], " ");
    let mut chars = flat.chars();
    let head: String = chars.by_ref().take(240).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

pub fn style_key_value_lines(report: &str, s: Style) -> String {
    if !s.enabled {
        return report.to_owned();
    }
    report
        .lines()
        .map(|line| {
            if let Some((key, val)) = line.split_once(' ')
                && matches!(
                    key,
                    "workspace" | "model" | "provider" | "api" | "effort" | "context" | "trust"
                )
            {
                return format!("{} {val}", s.bold(key));
            }
            if line.ends_with("[enabled]") || line.contains(", enabled]") {
                return line.replace("enabled]", &format!("{}]", s.ok("enabled")));
            }
            if line.contains(", disabled]") {
                return line.replace("disabled]", &format!("{}]", s.dim("disabled")));
            }
            if line.contains(" (manual only)") {
                return line.replace(" (manual only)", &s.dim(" (manual only)"));
            }
            if line.contains("not logged in") {
                return line.replace("not logged in", &s.warn("not logged in"));
            }
            if line.contains("logged in") {
                return line.replace("logged in", &s.ok("logged in"));
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_aligns_cjk_before_coloring() {
        let rows = vec![
            vec![
                ("中文".into(), accent_cell as fn(Style, &str) -> String),
                ("running".into(), status_cell),
            ],
            vec![("abc".into(), accent_cell), ("failed".into(), status_cell)],
        ];
        let plain = table_lines(&["名称", "状态"], &rows, Style::new(false));
        let lines: Vec<&str> = plain.lines().collect();
        assert_eq!(lines[0], "名称  状态");
        assert_eq!(lines[1], "中文  running");
        assert_eq!(lines[2], "abc   failed");

        let colored = table_lines(&["名称", "状态"], &rows, Style::new(true));
        let clines: Vec<&str> = colored.lines().collect();
        assert!(clines[0].contains("\x1b[1m名称\x1b[0m"));
        assert!(clines[1].contains("\x1b[36m中文\x1b[0m  \x1b[32mrunning\x1b[0m"));
        assert!(clines[2].contains("\x1b[36mabc\x1b[0m   \x1b[1;31mfailed\x1b[0m"));
    }

    #[test]
    fn resume_exit_omits_ansi_when_disabled_and_never_wraps_command() {
        let cmd = "praxis chat --session 's1' --workspace '/tmp/my dir'";
        let colored = format_resume_exit(true, Some(cmd), Style::new(true)).unwrap();
        let lines: Vec<&str> = colored.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("\x1b[33mturn continues in background\x1b[0m"));
        assert!(lines[1].contains("\x1b[1;36m继续会话\x1b[0m"));
        assert_eq!(lines[2], cmd);

        let plain = format_resume_exit(false, Some(cmd), Style::new(false)).unwrap();
        assert_eq!(plain, format!("继续会话\n{cmd}"));
        assert!(!plain.contains('\x1b'));
        assert!(format_resume_exit(false, None, Style::new(true)).is_none());
    }

    #[test]
    fn daemon_status_preserves_table_alignment_and_plain_mode() {
        let sample = "daemon running · pid 12 · build_match true\n\
            usage\n\
            ┌────────┬──────────┐\n\
            │ Window │ Requests │\n\
            └────────┴──────────┘";
        assert_eq!(style_daemon_status(sample, Style::new(false)), sample);
        let colored = style_daemon_status(sample, Style::new(true));
        assert!(colored.contains("\x1b[1mWindow\x1b[0m"));
        assert!(colored.contains("\x1b[1mRequests\x1b[0m"));
        assert!(colored.contains("\x1b[32m"));
    }

    #[test]
    fn artifact_table_keeps_double_space_name_aligned() {
        let items = vec![crate::rpc::types::ArtifactInfo {
            id: "art-1".into(),
            session_id: "s1".into(),
            turn_id: Some("t2".into()),
            name: Some("训练  结果.csv".into()),
            mime: Some("text/csv".into()),
            size: 128,
            sha256: Some("abc".into()),
            created_at: Some(0),
        }];
        let plain = artifact_table(&items, Style::new(false));
        let lines: Vec<&str> = plain.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[1].starts_with("art-1  训练  结果.csv  text/csv  128 B  session=s1 turn=t2"));

        let colored = artifact_table(&items, Style::new(true));
        let clines: Vec<&str> = colored.lines().collect();
        assert!(clines[1].contains(
            "\x1b[36mart-1\x1b[0m  训练  结果.csv  \x1b[2mtext/csv\x1b[0m  \x1b[2m128 B\x1b[0m"
        ));
    }

    #[test]
    fn style_log_line_highlights_tracing_and_respects_plain_mode() {
        let err = "2026-12-20T12:00:00.000Z ERROR praxis::daemon: socket failed";
        let warn = "2026-12-20T12:00:01.000Z  WARN praxis::rpc: slow client";
        let info = "2026-12-20T12:00:02.000Z  INFO praxis::daemon: listening";
        let cont = "  detail line";

        assert_eq!(style_log_line(err, Style::new(false)), err);
        assert_eq!(style_log_line(cont, Style::new(true)), cont);

        let err_c = style_log_line(err, Style::new(true));
        assert!(err_c.contains("\x1b[2m2026-12-20T12:00:00.000Z\x1b[0m"));
        assert!(err_c.contains("\x1b[1;31mERROR\x1b[0m"));
        assert!(err_c.contains("\x1b[36mpraxis::daemon\x1b[0m"));
        assert!(err_c.contains("\x1b[31msocket failed\x1b[0m"));

        let warn_c = style_log_line(warn, Style::new(true));
        assert!(warn_c.contains("\x1b[1;33mWARN\x1b[0m"));
        assert!(warn_c.contains("slow client"));

        let info_c = style_log_line(info, Style::new(true));
        assert!(info_c.contains("\x1b[32mINFO\x1b[0m"));

        let highlighted = style_log_line_with_highlights(
            "2026-12-20T12:00:01.000Z  WARN praxis::rpc: Timeout 连接超时",
            Style::new(true),
            &["timeout".into(), "连接".into()],
        );
        assert!(highlighted.contains("\x1b[1;30;43mTimeout\x1b[0m"));
        assert!(highlighted.contains("\x1b[1;30;43m连接\x1b[0m"));
    }

    #[test]
    fn style_daemon_manage_highlights_fields_and_preserves_plain() {
        let sample = "started pid=42 version=0.5.0 build_match=true active=0\n\
            \x20 replaced pid=10 version=0.4.0 build=0.4.0+old\n\
            \x20 build    0.5.0+new\n\
            \x20 socket   /tmp/daemon.sock\n\
            \x20 bridges  feishu (running pid=99)";
        assert_eq!(style_daemon_manage(sample, Style::new(false)), sample);
        let colored = style_daemon_manage(sample, Style::new(true));
        assert!(colored.contains("\x1b[1;32mstarted\x1b[0m"));
        assert!(colored.contains("\x1b[36m42\x1b[0m"));
        assert!(colored.contains("\x1b[33mreplaced\x1b[0m"));
        assert!(colored.contains("\x1b[36mfeishu\x1b[0m (\x1b[32mrunning\x1b[0m pid=99)"));
    }

    #[test]
    fn style_search_hit_highlights_utf8_ranges_and_preserves_plain() {
        let snippet = "排查缓存淘汰和 build_match 逻辑";
        let cjk_start = snippet.find("缓存淘汰").unwrap();
        let cjk_end = cjk_start + "缓存淘汰".len();
        let id_start = snippet.find("build_match").unwrap();
        let id_end = id_start + "build_match".len();
        let hit = crate::rpc::types::SearchHit {
            project: "/repo".into(),
            session_id: "sess-1".into(),
            name: Some("alpha".into()),
            turn_id: "t1".into(),
            seq: 7,
            cursor: 42,
            at: "2026-12-20T12:00:00Z".into(),
            kind: "question".into(),
            snippet: snippet.into(),
            match_ranges: vec![(cjk_start, cjk_end), (id_start, id_end)],
            score: Some(1.234),
        };
        let plain = style_search_hit(&hit, Style::new(false));
        assert!(!plain.contains('\x1b'));
        assert!(plain.contains("question alpha (sess-1) seq=7 2026-12-20T12:00:00Z score=1.23"));
        assert!(plain.contains(&format!("  {snippet}")));

        let colored = style_search_hit(&hit, Style::new(true));
        assert!(colored.contains("\x1b[36mquestion\x1b[0m"));
        assert!(colored.contains("\x1b[1;30;43m缓存淘汰\x1b[0m"));
        assert!(colored.contains("\x1b[1;30;43mbuild_match\x1b[0m"));
    }
}
