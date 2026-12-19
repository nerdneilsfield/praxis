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

    pub fn error(self, text: &str) -> String {
        self.paint("31", text)
    }

    pub fn error_bold(self, text: &str) -> String {
        self.paint("1;31", text)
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
}
