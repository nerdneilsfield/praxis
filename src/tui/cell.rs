//! The records of a conversation. A record keeps its source data and makes
//! its lines for whatever width is asked, so the scrollback, a reflow after a
//! resize and the full transcript all come from the same data.

use super::{markdown, theme};
use crate::images::ImageRef;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Widget},
};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

/// Lines of a failed execution's result the folded record shows.
const TAIL: usize = 3;

/// Code lines, output lines and diff lines the light level keeps.
const LIGHT_CODE: usize = 12;
const LIGHT_OUTPUT: usize = 20;
const LIGHT_DIFF: usize = 40;

/// How much of an execution and of reasoning is shown; Ctrl+O cycles it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Detail {
    #[default]
    Summary,
    Folded,
    Light,
    Full,
}

impl Detail {
    pub fn next(self) -> Self {
        match self {
            Self::Summary => Self::Folded,
            Self::Folded => Self::Light,
            Self::Light => Self::Full,
            Self::Full => Self::Summary,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Summary => "精简",
            Self::Folded => "折叠",
            Self::Light => "轻度展开",
            Self::Full => "完全展开",
        }
    }
}

fn omitted(count: usize) -> Line<'static> {
    Line::styled(format!("  … 省略 {count} 行"), theme::muted())
}

/// The first span of a line of a card. It is drawn as a bar down every row
/// the line takes, so wrapped rows keep it.
const BAR: &str = "┃ ";
const BAR_WIDTH: u16 = 2;

pub enum Cell {
    Pictures(Vec<ImageRef>),
    User {
        text: String,
        seq: Option<i64>,
        /// When the message was written, as RFC 3339; empty when unknown.
        at: String,
        /// The channel the message came from, when not from a terminal.
        origin: Option<String>,
        /// The images of the message. The full-screen layout draws them below
        /// the card; everywhere else a line stands for each.
        images: Vec<ImageRef>,
    },
    /// Markdown of the model. A long answer is several cells; the first one
    /// carries the heading of the card.
    Assistant {
        text: String,
        head: bool,
        /// The time shown on the heading: set on the first heading of a
        /// reply, empty elsewhere.
        at: String,
    },
    /// The model's reasoning before a reply, folded to one line unless the
    /// reasoning is shown.
    Reasoning(String),
    Exec(Exec),
    /// The files a turn changed, from a `workspace_changed` event.
    Changes(Vec<Change>),
    Compaction(String),
    Notice(String),
    Error(String),
    Table {
        title: Option<String>,
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Panel {
        id: String,
        revision: u64,
        title: String,
        body: String,
        actions: Vec<String>,
    },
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

/// One file of a `workspace_changed` event.
pub struct Change {
    pub path: String,
    pub status: String,
    pub added: u64,
    pub removed: u64,
    pub binary: bool,
    pub diff: Option<String>,
}

impl Change {
    /// The files of a `workspace_changed` payload.
    pub fn parse(payload: &Value) -> Vec<Self> {
        payload["files"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|file| Self {
                path: file["path"].as_str().unwrap_or_default().to_owned(),
                status: file["status"].as_str().unwrap_or_default().to_owned(),
                added: file["added"].as_u64().unwrap_or_default(),
                removed: file["removed"].as_u64().unwrap_or_default(),
                binary: file["binary"] == true,
                diff: file["diff"].as_str().map(str::to_owned),
            })
            .collect()
    }
}

fn changes(files: &[Change], width: u16, detail: Detail) -> Vec<Line<'static>> {
    let added: u64 = files.iter().map(|file| file.added).sum();
    let removed: u64 = files.iter().map(|file| file.removed).sum();
    let mut head = format!("✎ 改动 {} 个文件  +{added} −{removed}", files.len());
    if detail == Detail::Summary {
        return vec![Line::styled(head, theme::accent())];
    }
    if detail == Detail::Folded {
        let names = files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>();
        head.push_str("  ");
        head.push_str(&names.join(" "));
        let room = usize::from(width).saturating_sub(usize::from(BAR_WIDTH));
        return separated(card(
            vec![Line::styled(
                super::view::elide_middle(&head, room),
                theme::muted(),
            )],
            theme::palette().accent,
        ));
    }
    let mut lines = vec![Line::styled(head, theme::muted())];
    for file in files {
        let path = crate::refine::visible(&file.path);
        let mut title = format!("{path}  +{} −{}", file.added, file.removed);
        if file.binary {
            title.push_str("  二进制");
        } else if file.status != "modified" {
            title.push_str(&format!("  {}", file.status));
        }
        lines.push(Line::styled(title, theme::bold()));
        let Some(diff) = &file.diff else {
            continue;
        };
        let rows: Vec<&str> = diff.lines().collect();
        let keep = if detail == Detail::Light {
            LIGHT_DIFF.min(rows.len())
        } else {
            rows.len()
        };
        lines.extend(rows[..keep].iter().map(|row| {
            let clean = crate::refine::visible(&row.replace('\t', "    "));
            Line::styled(format!("  {clean}"), theme::diff_color(row))
        }));
        if keep < rows.len() {
            lines.push(omitted(rows.len() - keep));
        }
    }
    separated(card(lines, theme::palette().accent))
}

/// A successful run can span several reasoning messages. Failures and all
/// user-visible records terminate the group.
pub fn activity_len(cells: &[Cell]) -> usize {
    cells
        .iter()
        .take_while(|cell| {
            matches!(
                cell,
                Cell::Reasoning(_) | Cell::Exec(Exec { failed: false, .. })
            )
        })
        .count()
}

pub fn activity(cells: &[Cell], running: Option<&Running>, width: u16) -> Option<Line<'static>> {
    let mut count = 0;
    let mut last = None;
    for cell in cells {
        if let Cell::Exec(exec) = cell {
            count += 1;
            last = Some(exec);
        }
    }
    let (prefix, code, color) = if let Some(run) = running {
        let name = language_name(run.language);
        (
            format!("▸ {} 次调用 · 正在执行 {name} ", count + 1),
            &run.code,
            theme::palette().warn,
        )
    } else {
        let exec = last?;
        (
            format!("▸ {count} 次调用 · {} ", language_name(exec.language)),
            &exec.code,
            theme::palette().accent,
        )
    };
    let room = usize::from(width).saturating_sub(prefix.width());
    Some(Line::from(vec![
        Span::styled(truncate(&prefix, width.into()), theme::fg(color)),
        Span::styled(truncate(first_line(code), room), theme::muted()),
    ]))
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

    fn color(&self) -> Color {
        if self.failed {
            theme::palette().error
        } else {
            theme::palette().ok
        }
    }

    /// The mark, the language, the first line of the code and the badges of
    /// the exit code and the time it took.
    fn header(&self, width: u16) -> Line<'static> {
        let color = self.color();
        let exit = match self.exit {
            Some(code) if self.failed => format!(" exit {code} "),
            None if self.failed => " 失败 ".to_owned(),
            _ => String::new(),
        };
        let time = format!(" {} ", duration(self.millis));
        let name = language_name(self.language);
        let room = usize::from(width)
            .saturating_sub(usize::from(BAR_WIDTH) + name.len() + exit.len() + time.len() + 6);
        let mut spans = vec![
            Span::styled(if self.failed { "✗ " } else { "✓ " }, theme::fg(color)),
            Span::styled(name, theme::muted()),
            Span::raw("  "),
            Span::raw(truncate(first_line(&self.code), room)),
            Span::raw("  "),
        ];
        if !exit.is_empty() {
            spans.push(Span::styled(exit, theme::fg(color)));
        }
        spans.push(Span::styled(time, theme::muted()));
        Line::from(spans)
    }

    /// The header, and for a failure the last lines of its result.
    fn folded(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = vec![self.header(width)];
        if self.failed {
            let shown: Vec<&str> = self
                .output
                .lines()
                .filter(|l| !l.trim().is_empty())
                .collect();
            let room = usize::from(width).saturating_sub(usize::from(BAR_WIDTH) + 2);
            for line in &shown[shown.len().saturating_sub(TAIL)..] {
                lines.push(Line::styled(
                    format!("  {}", truncate(line, room)),
                    theme::muted(),
                ));
            }
        }
        separated(card(lines, self.color()))
    }

    /// The code and the result, all of it or the light part. Their lines
    /// are marked as code so that they are not wrapped.
    fn expanded(&self, width: u16, detail: Detail) -> Vec<Line<'static>> {
        let light = detail == Detail::Light;
        let mut lines = vec![self.header(width)];
        let code = theme::surface();
        let source: Vec<&str> = self.code.lines().collect();
        let keep = if light {
            LIGHT_CODE.min(source.len())
        } else {
            source.len()
        };
        for line in &source[..keep] {
            lines.push(Line::styled(format!("  {line}"), code));
        }
        if keep < source.len() {
            lines.push(omitted(source.len() - keep));
        }
        if !self.output.is_empty() {
            lines.push(Line::styled("结果", theme::muted()));
            let rows: Vec<&str> = self.output.lines().collect();
            let diff = rows
                .iter()
                .any(|row| row.starts_with("@@") || row.starts_with("diff --git"));
            let (from, to) = match (light, diff) {
                (false, _) => (0, rows.len()),
                (true, true) => (0, LIGHT_DIFF.min(rows.len())),
                (true, false) => (rows.len().saturating_sub(LIGHT_OUTPUT), rows.len()),
            };
            if from > 0 {
                lines.push(omitted(from));
            }
            for row in &rows[from..to] {
                let style = if diff { theme::diff_color(row) } else { code };
                lines.push(Line::styled(format!("  {row}"), style));
            }
            if to < rows.len() {
                lines.push(omitted(rows.len() - to));
            }
        }
        if self.truncated {
            lines.push(Line::styled("已截断", theme::muted()));
        }
        if let Some(id) = &self.output_id {
            lines.push(Line::styled(format!("outputId {id}"), theme::muted()));
        }
        separated(card(lines, self.color()))
    }
}

impl Running {
    pub fn lines(&self, width: u16, detail: Detail, frame: usize) -> Vec<Line<'static>> {
        const SPINNER: [&str; 4] = ["⠋", "⠙", "⠸", "⠴"];
        let name = language_name(self.language);
        let elapsed = format!("  {}s", self.started.elapsed().as_secs());
        let room = usize::from(width)
            .saturating_sub(usize::from(BAR_WIDTH) + name.len() + elapsed.len() + 4);
        let mut lines = vec![Line::from(vec![
            Span::styled(
                SPINNER[frame % SPINNER.len()],
                theme::fg(theme::palette().warn),
            ),
            Span::raw(" "),
            Span::styled(name, theme::muted()),
            Span::raw("  "),
            Span::raw(truncate(first_line(&self.code), room)),
            Span::styled(elapsed, theme::muted()),
        ])];
        if detail != Detail::Folded {
            let source: Vec<&str> = self.code.lines().collect();
            let keep = match detail {
                Detail::Light => LIGHT_CODE.min(source.len()),
                _ => source.len(),
            };
            lines.extend(
                source[..keep]
                    .iter()
                    .map(|line| Line::styled(format!("  {line}"), Style::default())),
            );
            if keep < source.len() {
                lines.push(omitted(source.len() - keep));
            }
        }
        separated(card(lines, theme::palette().warn))
    }
}

impl Cell {
    /// The lines of the record at the level of `detail`.
    pub fn lines(&self, width: u16, height: Option<u16>, detail: Detail) -> Vec<Line<'static>> {
        match self {
            Self::Pictures(images) => images
                .iter()
                .enumerate()
                .map(|(i, image)| Line::styled(image.label(i + 1), theme::muted()))
                .collect(),
            Self::User {
                text,
                seq,
                at,
                origin,
                images,
            } => {
                let label = theme::fg(theme::palette().violet).add_modifier(Modifier::BOLD);
                let mut lines: Vec<Line<'static>> = text
                    .lines()
                    .enumerate()
                    .map(|(index, line)| {
                        let prefix = if index == 0 {
                            Span::styled("你 › ", label)
                        } else {
                            Span::raw("     ")
                        };
                        Line::from(vec![prefix, Span::raw(line.to_owned())])
                    })
                    .collect();
                if lines.is_empty() {
                    lines.push(Line::styled("你 ›", label));
                }
                if let (Some(seq), Some(last)) = (seq, lines.last_mut()) {
                    last.push_span(Span::styled(format!("  #{seq}"), theme::muted()));
                    if let Some(origin) = origin {
                        last.push_span(Span::styled(format!("  · {origin}"), theme::muted()));
                    }
                }
                if let (Some(time), Some(last)) = (stamp(at), lines.last_mut()) {
                    last.push_span(Span::styled(format!("  {time}"), theme::muted()));
                }
                lines.extend(images.iter().enumerate().map(|(index, image)| {
                    Line::styled(format!("     {}", image.label(index + 1)), theme::muted())
                }));
                separated(card(lines, theme::palette().violet))
            }
            Self::Assistant { text, head, at } => answer(text, width, height, *head, at),
            Self::Reasoning(text) => reasoning(text, detail),
            Self::Changes(files) => changes(files, width, detail),
            Self::Exec(exec) if matches!(detail, Detail::Summary | Detail::Folded) => {
                exec.folded(width)
            }
            Self::Exec(exec) => exec.expanded(width, detail),
            Self::Compaction(text) => vec![Line::styled(
                format!("◈ {text}"),
                theme::accent().add_modifier(Modifier::BOLD),
            )],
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
                        theme::fg(theme::palette().error),
                    )
                })
                .collect(),
            Self::Table {
                title,
                columns,
                rows,
            } => {
                let escape =
                    |cell: &str| cell.replace('|', "\\|").replace(['\r', '\n', '\x1b'], " ");
                let mut md = String::new();
                if !columns.is_empty() {
                    md.push('|');
                    for col in columns {
                        md.push(' ');
                        md.push_str(&escape(col));
                        md.push_str(" |");
                    }
                    md.push('\n');
                    md.push('|');
                    for _ in columns {
                        md.push_str(" --- |");
                    }
                    md.push('\n');
                    for row in rows {
                        md.push('|');
                        for idx in 0..columns.len() {
                            let val = row.get(idx).map(String::as_str).unwrap_or_default();
                            md.push(' ');
                            md.push_str(&escape(val));
                            md.push_str(" |");
                        }
                        md.push('\n');
                    }
                }
                let mut lines = Vec::new();
                if let Some(title) = title.as_deref().filter(|s| !s.is_empty()) {
                    lines.push(Line::styled(
                        title.replace(['\r', '\n', '\x1b'], " "),
                        theme::accent().add_modifier(Modifier::BOLD),
                    ));
                }
                lines.extend(markdown::render(
                    md.trim_end(),
                    width.saturating_sub(BAR_WIDTH),
                    height,
                ));
                separated(card(lines, theme::palette().accent))
            }
            Self::Panel {
                revision,
                title,
                body,
                actions,
                ..
            } => {
                let mut lines = vec![Line::from(vec![
                    Span::styled(
                        title.replace(['\r', '\n', '\x1b'], " "),
                        theme::accent().add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("  r{revision}"), theme::muted()),
                ])];
                if !body.trim().is_empty() {
                    lines.extend(markdown::render(
                        body.trim_end(),
                        width.saturating_sub(BAR_WIDTH),
                        height,
                    ));
                }
                if !actions.is_empty() {
                    let row = actions
                        .iter()
                        .map(|label| format!("[{}]", label.replace(['\r', '\n', '\x1b'], " ")))
                        .collect::<Vec<_>>()
                        .join("  ");
                    lines.push(Line::styled(row, theme::muted()));
                }
                separated(card(lines, theme::palette().accent))
            }
        }
    }
}

/// Reasoning as one line with its length, followed by its text unless
/// folded; the light level keeps the first lines.
pub fn reasoning(text: &str, detail: Detail) -> Vec<Line<'static>> {
    if detail == Detail::Summary {
        return Vec::new();
    }
    let text = text.trim();
    let mark = if detail == Detail::Folded {
        "▸"
    } else {
        "▾"
    };
    let mut lines = vec![Line::styled(
        format!("{mark} 思考 · {} 字", text.chars().count()),
        theme::muted(),
    )];
    if detail != Detail::Folded {
        let rows: Vec<&str> = text.lines().collect();
        let keep = match detail {
            Detail::Light => LIGHT_CODE.min(rows.len()),
            _ => rows.len(),
        };
        lines.extend(
            rows[..keep]
                .iter()
                .map(|line| Line::styled(format!("  {line}"), theme::muted())),
        );
        if keep < rows.len() {
            lines.push(omitted(rows.len() - keep));
        }
    }
    separated(lines)
}

/// A part of an answer as lines of the assistant's card. The first part
/// starts the card with a blank line and the label; a later part continues it.
pub fn answer(
    text: &str,
    width: u16,
    height: Option<u16>,
    head: bool,
    at: &str,
) -> Vec<Line<'static>> {
    let body = markdown::render(text.trim_end(), width.saturating_sub(BAR_WIDTH), height);
    if head {
        let mut label = Line::styled("助手", theme::accent().add_modifier(Modifier::BOLD));
        if let Some(time) = stamp(at) {
            label.push_span(Span::styled(format!("  {time}"), theme::muted()));
        }
        let mut lines = vec![label];
        lines.extend(body);
        separated(card(lines, theme::palette().accent))
    } else {
        let mut lines = vec![Line::default()];
        lines.extend(body);
        card(lines, theme::palette().accent)
    }
}

/// The local date and time of a message, if it is known.
fn stamp(at: &str) -> Option<String> {
    let time = chrono::DateTime::parse_from_rfc3339(at).ok()?;
    Some(
        time.with_timezone(&chrono::Local)
            .format("%m-%d %H:%M")
            .to_string(),
    )
}

/// A card with the blank line that parts it from the record before.
fn separated(card: Vec<Line<'static>>) -> Vec<Line<'static>> {
    let mut lines = vec![Line::default()];
    lines.extend(card);
    lines
}

/// The lines with the bar of a card in `color` in front.
fn card(lines: Vec<Line<'static>>, color: Color) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|mut line| {
            line.spans.insert(0, Span::styled(BAR, theme::fg(color)));
            line
        })
        .collect()
}

/// The style of the bar of a card line, and the line without it.
fn split_bar(line: &Line<'static>) -> (Option<Style>, Line<'static>) {
    match line.spans.first() {
        Some(first) if first.content == BAR => {
            let mut rest = line.clone();
            rest.spans.remove(0);
            (Some(first.style), rest)
        }
        _ => (None, line.clone()),
    }
}

fn first_line(code: &str) -> &str {
    code.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
}

fn truncate(text: &str, room: usize) -> String {
    if room == 0 {
        return String::new();
    }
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

/// The rows of `line` wrapped at `width` columns. Words stay whole, a word
/// wider than a row is split, and a wide character never starts in the last
/// column. ratatui's own wrapping can place one there (a long run of Chinese
/// after a one-column word), and the terminal then wraps it onto the next row.
fn wrap(line: &Line<'static>, width: u16) -> Vec<Line<'static>> {
    #[derive(PartialEq)]
    enum Kind {
        Space,
        Wide,
        Word,
    }
    let columns = |symbol: &str| UnicodeWidthStr::width(symbol);
    let kind = |symbol: &str| match columns(symbol) {
        _ if symbol.chars().all(char::is_whitespace) => Kind::Space,
        2.. => Kind::Wide,
        _ => Kind::Word,
    };
    let room = usize::from(width.max(1));
    let cells: Vec<(&str, Style)> = line
        .spans
        .iter()
        .flat_map(|span| span.styled_graphemes(Style::default()))
        .map(|grapheme| (grapheme.symbol, grapheme.style))
        .collect();
    let mut rows: Vec<Vec<(&str, Style)>> = vec![Vec::new()];
    let mut used = 0;
    let mut start = 0;
    while start < cells.len() {
        let first = kind(cells[start].0);
        let mut end = start + 1;
        while first != Kind::Wide && end < cells.len() && kind(cells[end].0) == first {
            end += 1;
        }
        let token = &cells[start..end];
        let wide: usize = token.iter().map(|(symbol, _)| columns(symbol)).sum();
        start = end;
        if used + wide <= room {
            rows.last_mut().unwrap().extend_from_slice(token);
            used += wide;
        } else if first == Kind::Space {
            if used > 0 && start < cells.len() {
                rows.push(Vec::new());
                used = 0;
            }
        } else {
            if used > 0 {
                rows.push(Vec::new());
                used = 0;
            }
            for &(symbol, style) in token {
                let width = columns(symbol);
                if used > 0 && used + width > room {
                    rows.push(Vec::new());
                    used = 0;
                }
                rows.last_mut().unwrap().push((symbol, style));
                used += width;
            }
        }
    }
    rows.into_iter()
        .map(|row| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut text = String::new();
            let mut style = Style::default();
            for (symbol, next) in row {
                if next != style && !text.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut text), style));
                }
                style = next;
                text.push_str(symbol);
            }
            if !text.is_empty() {
                spans.push(Span::styled(text, style));
            }
            Line::from(spans).style(line.style)
        })
        .collect()
}

/// How many rows a line takes when it is wrapped at `width`.
pub fn height(line: &Line<'static>, width: u16) -> u16 {
    let (bar, body) = split_bar(line);
    let width = if bar.is_some() {
        width.saturating_sub(BAR_WIDTH)
    } else {
        width
    };
    u16::try_from(wrap(&body, width).len()).unwrap_or(u16::MAX)
}

/// Draw one line into `area`. A card line has its bar on every row. With
/// `left`, a code line is not wrapped and is moved `left` columns instead.
pub fn draw_line(line: &Line<'static>, area: Rect, buffer: &mut Buffer, left: Option<u16>) {
    let (bar, body) = split_bar(line);
    let mut area = area;
    if let Some(style) = bar {
        for y in area.top()..area.bottom() {
            buffer[(area.x, y)].set_symbol("┃").set_style(style);
        }
        let cut = (BAR_WIDTH).min(area.width);
        area.x += cut;
        area.width -= cut;
    }
    match left {
        Some(left) if markdown::is_code(line) => {
            Paragraph::new(body).scroll((0, left)).render(area, buffer);
        }
        _ => {
            for (row, y) in wrap(&body, area.width)
                .into_iter()
                .zip(area.top()..area.bottom())
            {
                row.render(Rect::new(area.x, y, area.width, 1), buffer);
            }
        }
    }
}

/// Draw lines into a buffer as wide as the terminal and as tall as they are
/// when wrapped.
pub fn rows(lines: &[Line<'static>], width: u16) -> Buffer {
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
        draw_line(line, Rect::new(0, y, width, rows), &mut buffer, None);
        y += rows;
    }
    buffer
}
