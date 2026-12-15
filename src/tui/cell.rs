//! The records of a conversation. A record keeps its source data and makes
//! its lines for whatever width is asked, so the scrollback, a reflow after a
//! resize and the full transcript all come from the same data.

use super::{markdown, theme};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Widget, Wrap},
};
use serde_json::Value;

/// Lines of a finished execution's result the summary shows.
const TAIL: usize = 4;

pub enum Cell {
    User {
        text: String,
        seq: Option<i64>,
        /// The channel the message came from, when not from a terminal.
        origin: Option<String>,
    },
    /// Markdown of the model. A long answer is several cells.
    Assistant(String),
    Exec(Exec),
    Notice(String),
    Error(String),
}

/// An execution that has finished.
pub struct Exec {
    pub language: &'static str,
    pub code: String,
    pub output: String,
    pub output_id: Option<String>,
    pub truncated: bool,
    pub exit: Option<i64>,
    pub failed: bool,
    pub millis: u64,
}

/// An execution that has started and not finished.
pub struct Running {
    pub language: &'static str,
    pub code: String,
    pub started: std::time::Instant,
}

pub fn language_name(language: &str) -> &'static str {
    if language == "python" {
        "Python"
    } else {
        "Shell"
    }
}

impl Exec {
    /// The record of an `execution_finished` payload.
    pub fn finished(language: &'static str, code: String, payload: &Value) -> Self {
        let raw = payload["output"].as_str().unwrap_or_default();
        let value = serde_json::from_str::<Value>(raw).unwrap_or(Value::Null);
        let timed_out = value["timedOut"] == true;
        let error = payload["error"].as_str().or(value["error"].as_str());
        let output = if let Some(text) = value["output"].as_str() {
            text.to_owned()
        } else if timed_out {
            "timed out".to_owned()
        } else if let Some(error) = error {
            error.to_owned()
        } else if value.is_null() {
            raw.to_owned()
        } else {
            String::new()
        };
        let exit = value["exitCode"].as_i64();
        let output = output
            .lines()
            .map(|line| crate::refine::visible(&line.replace('\t', "    ")))
            .collect::<Vec<_>>()
            .join("\n");
        Self {
            language,
            code,
            output,
            output_id: value["outputId"].as_str().map(str::to_owned),
            truncated: value["truncated"] == true,
            failed: timed_out
                || error.is_some()
                || payload["unknown"] == true
                || exit.is_some_and(|code| code != 0),
            exit,
            millis: payload["duration_ms"].as_u64().unwrap_or_default(),
        }
    }

    fn header(&self, width: u16) -> Line<'static> {
        let (mark, color) = if self.failed {
            ("✗", theme::ERROR)
        } else {
            ("✓", theme::OK)
        };
        let meta = match self.exit {
            Some(code) => format!("exit {code} · {}", duration(self.millis)),
            None => duration(self.millis),
        };
        let name = language_name(self.language);
        let room = usize::from(width).saturating_sub(name.len() + meta.len() + 8);
        Line::from(vec![
            Span::styled(mark, theme::fg(color)),
            Span::raw(" "),
            Span::styled(name, theme::bold()),
            Span::raw("  "),
            Span::raw(truncate(first_line(&self.code), room)),
            Span::styled(format!("  {meta}"), theme::muted()),
        ])
    }

    fn summary(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = vec![self.header(width)];
        let shown: Vec<&str> = self
            .output
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect();
        let tail = &shown[shown.len().saturating_sub(TAIL)..];
        let room = usize::from(width).saturating_sub(4);
        for line in tail {
            lines.push(Line::styled(
                format!("  │ {}", truncate(line, room)),
                theme::muted(),
            ));
        }
        let total = self.output.lines().count();
        if tail.len() < total || self.truncated {
            let mut footer = format!("  └ {total} 行");
            if self.truncated {
                footer.push_str(" · 已截断");
            }
            if let Some(id) = &self.output_id {
                footer.push_str(&format!(" · outputId {id}"));
            }
            lines.push(Line::styled(footer, theme::muted()));
        }
        lines
    }

    /// All of the code and the result, for the full transcript. Their lines
    /// are marked as code so that they are not wrapped there.
    fn full(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = vec![self.header(width)];
        let code = Style::default().bg(theme::CODE_BG);
        for line in self.code.lines() {
            lines.push(Line::styled(format!("  │ {line}"), code));
        }
        if !self.output.is_empty() {
            lines.push(Line::styled("  结果", theme::muted()));
            for line in self.output.lines() {
                lines.push(Line::styled(format!("  │ {line}"), code));
            }
        }
        if let Some(id) = &self.output_id {
            lines.push(Line::styled(format!("  outputId {id}"), theme::muted()));
        }
        lines
    }
}

impl Running {
    pub fn lines(&self, width: u16, detail: bool, frame: usize) -> Vec<Line<'static>> {
        const SPINNER: [&str; 4] = ["⠋", "⠙", "⠸", "⠴"];
        let name = language_name(self.language);
        let elapsed = format!("  {}s", self.started.elapsed().as_secs());
        let room = usize::from(width).saturating_sub(name.len() + elapsed.len() + 4);
        let mut lines = vec![Line::from(vec![
            Span::styled(SPINNER[frame % SPINNER.len()], theme::fg(theme::WARN)),
            Span::raw(" "),
            Span::styled(name, theme::bold()),
            Span::raw("  "),
            Span::raw(truncate(first_line(&self.code), room)),
            Span::styled(elapsed, theme::muted()),
        ])];
        if detail {
            lines.extend(
                self.code
                    .lines()
                    .map(|line| Line::styled(format!("  │ {line}"), theme::muted())),
            );
        }
        lines
    }
}

impl Cell {
    pub fn lines(&self, width: u16) -> Vec<Line<'static>> {
        match self {
            Self::User { text, seq, origin } => {
                let mut lines: Vec<Line<'static>> = text
                    .lines()
                    .enumerate()
                    .map(|(index, line)| {
                        let prefix = if index == 0 {
                            Span::styled(
                                "› ",
                                theme::fg(theme::VIOLET).add_modifier(Modifier::BOLD),
                            )
                        } else {
                            Span::raw("  ")
                        };
                        Line::from(vec![prefix, Span::raw(line.to_owned())])
                    })
                    .collect();
                if lines.is_empty() {
                    lines.push(Line::raw("›"));
                }
                if let (Some(seq), Some(last)) = (seq, lines.last_mut()) {
                    last.push_span(Span::styled(format!("  #{seq}"), theme::muted()));
                    if let Some(origin) = origin {
                        last.push_span(Span::styled(format!("  · {origin}"), theme::muted()));
                    }
                }
                lines.push(Line::default());
                lines
            }
            Self::Assistant(text) => {
                let mut lines = markdown::render(text.trim_end(), width);
                lines.push(Line::default());
                lines
            }
            Self::Exec(exec) => exec.summary(width),
            Self::Notice(text) => text
                .lines()
                .enumerate()
                .map(|(index, line)| {
                    Line::styled(
                        format!("{}{line}", if index == 0 { "· " } else { "  " }),
                        theme::muted(),
                    )
                })
                .collect(),
            Self::Error(text) => text
                .lines()
                .enumerate()
                .map(|(index, line)| {
                    Line::styled(
                        format!("{}{line}", if index == 0 { "✗ " } else { "  " }),
                        theme::fg(theme::ERROR),
                    )
                })
                .collect(),
        }
    }

    /// The lines of the full transcript.
    pub fn full_lines(&self, width: u16) -> Vec<Line<'static>> {
        match self {
            Self::Exec(exec) => exec.full(width),
            other => other.lines(width),
        }
    }
}

fn first_line(code: &str) -> &str {
    code.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
}

fn truncate(text: &str, room: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for character in text.chars() {
        let width = Span::raw(character.to_string()).width();
        if used + width > room.saturating_sub(1) && Span::raw(text).width() > room {
            out.push('…');
            return out;
        }
        used += width;
        out.push(character);
    }
    out
}

fn duration(millis: u64) -> String {
    if millis >= 1000 {
        format!("{:.1}s", millis as f64 / 1000.0)
    } else {
        format!("{millis}ms")
    }
}

/// How many rows a line takes when it is wrapped at `width`.
pub fn height(line: &Line<'_>, width: u16) -> u16 {
    let rows = Paragraph::new(line.clone())
        .wrap(Wrap { trim: false })
        .line_count(width.max(1));
    u16::try_from(rows).unwrap_or(u16::MAX).max(1)
}

/// Draw lines into a buffer as wide as the terminal and as tall as they are
/// when wrapped.
pub fn rows(lines: &[Line<'_>], width: u16) -> Buffer {
    let heights: Vec<u16> = lines.iter().map(|line| height(line, width)).collect();
    let total = heights.iter().map(|h| usize::from(*h)).sum::<usize>();
    let mut buffer = Buffer::empty(Rect::new(
        0,
        0,
        width,
        u16::try_from(total).unwrap_or(u16::MAX),
    ));
    let mut y = 0u16;
    for (line, rows) in lines.iter().zip(heights) {
        if y.saturating_add(rows) > buffer.area.height {
            break;
        }
        Paragraph::new(line.clone())
            .wrap(Wrap { trim: false })
            .render(Rect::new(0, y, width, rows), &mut buffer);
        y += rows;
    }
    buffer
}
