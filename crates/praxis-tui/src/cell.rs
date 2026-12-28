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
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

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
        sender: Option<String>,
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
    /// Structured web search progress, results, and citations.
    WebSearch(crate::web_search::WebSearchEvent),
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
    /// The call_id of the execution, when the event had one.
    pub id: Option<String>,
    /// The seq of the `execution_finished` event; the identity when there is no call_id.
    pub seq: i64,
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

fn web_search_lines(
    event: &crate::web_search::WebSearchEvent,
    width: u16,
    detail: Detail,
) -> Vec<Line<'static>> {
    let clean = |s: &str| s.replace(['\r', '\n', '\x1b'], " ");
    let query = clean(event.query.trim());
    let title = if query.is_empty() {
        format!("搜索 · {}", clean(&event.backend))
    } else {
        format!("搜索 · {} · \"{query}\"", clean(&event.backend))
    };
    let mut head = vec![Span::styled(
        title,
        theme::accent().add_modifier(Modifier::BOLD),
    )];
    if event.provider_executed {
        head.push(Span::styled("  Provider", theme::muted()));
    }
    let status = if let Some(err) = event.error.as_deref() {
        Span::styled(
            format!("  失败: {}", clean(err)),
            theme::fg(theme::palette().error),
        )
    } else if event.backend == "searching" {
        Span::styled("  进行中…", theme::muted())
    } else {
        Span::styled(format!("  {} 条结果", event.results.len()), theme::muted())
    };
    head.push(status);
    let mut lines = vec![Line::from(head)];
    let limit = match detail {
        Detail::Summary => 3,
        Detail::Folded => 5,
        Detail::Light => 8,
        Detail::Full => event.results.len(),
    };
    let max_width = usize::from(width.saturating_sub(BAR_WIDTH));
    for (idx, item) in event.results.iter().take(limit).enumerate() {
        let mut label = format!("{}. {}", idx + 1, clean(&item.title));
        if let Some(date) = item.published_at.as_deref().filter(|s| !s.is_empty()) {
            label.push_str(&format!(" ({})", clean(date)));
        }
        lines.push(Line::styled(
            label,
            Style::default().add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::styled(
            format!("   {}", clean(&item.url)),
            theme::accent(),
        ));
        if detail != Detail::Summary && !item.snippet.trim().is_empty() {
            let mut snippet = clean(item.snippet.trim());
            let limit = max_width.saturating_sub(3);
            if detail != Detail::Full && snippet.width() > limit {
                let mut shortened = String::new();
                let mut used = 0;
                for ch in snippet.chars() {
                    let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
                    if used + cw + 1 > limit {
                        break;
                    }
                    used += cw;
                    shortened.push(ch);
                }
                shortened.push('…');
                snippet = shortened;
            }
            lines.push(Line::styled(format!("   {snippet}"), theme::muted()));
        }
    }
    if event.results.len() > limit {
        lines.push(omitted(event.results.len() - limit));
    }
    let extra_cites: Vec<_> = event
        .citations
        .iter()
        .filter(|cite| !event.results.iter().any(|r| r.url == cite.url))
        .collect();
    if !extra_cites.is_empty() {
        lines.push(Line::styled(
            format!(
                "引用 ({}): {}",
                extra_cites.len(),
                extra_cites
                    .iter()
                    .take(if detail == Detail::Full {
                        extra_cites.len()
                    } else {
                        3
                    })
                    .map(|c| match c.title.as_deref().filter(|s| !s.is_empty()) {
                        Some(t) => format!("{} ({})", clean(t), clean(&c.url)),
                        None => clean(&c.url),
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            ),
            theme::muted(),
        ));
    }
    if !event.results.is_empty() || !event.citations.is_empty() {
        lines.push(Line::styled(
            "点击或 /sources 查看、复制、引用",
            theme::muted(),
        ));
    }
    let color = if event.error.is_some() {
        theme::palette().error
    } else {
        theme::palette().accent
    };
    separated(card(lines, color))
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

/// The group header of the summary level: the number of calls, the language
/// of the last one and the time all of them took; while one runs, its
/// language and the time since it started.
pub fn activity(cells: &[Cell], running: Option<&Running>, width: u16) -> Option<Line<'static>> {
    let mut count = 0;
    let mut millis = 0;
    let mut last = None;
    for cell in cells {
        if let Cell::Exec(exec) = cell {
            count += 1;
            millis += exec.millis;
            last = Some(exec);
        }
    }
    let (head, time, color) = if let Some(run) = running {
        (
            format!(
                "▸ {} 次调用 · 正在执行 {} ",
                count + 1,
                language_name(run.language)
            ),
            format!(" {}s ", run.started.elapsed().as_secs()),
            theme::palette().warn,
        )
    } else if let Some(exec) = last {
        (
            format!("▸ {count} 次调用 · 最近 {} ", language_name(exec.language)),
            format!(" {} ", duration(millis)),
            theme::palette().accent,
        )
    } else {
        let chars: usize = cells
            .iter()
            .filter_map(|cell| match cell {
                Cell::Reasoning(text) => Some(text.trim().chars().count()),
                _ => None,
            })
            .sum();
        if chars == 0 {
            return None;
        }
        (
            format!("▸ 思考 · {chars} 字"),
            String::new(),
            theme::palette().accent,
        )
    };
    let room = usize::from(width).saturating_sub(usize::from(BAR_WIDTH));
    let space = room.saturating_sub(head.width() + time.width());
    Some(Line::from(vec![
        Span::styled(truncate(&head, room), theme::fg(color)),
        Span::raw(" ".repeat(space)),
        Span::styled(time, theme::muted()),
    ]))
}

/// An execution that has started and not finished.
pub struct Running {
    pub execution_id: String,
    pub output: String,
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
            id: None,
            seq: 0,
        }
    }

    /// The short reason of a failed execution: a structured error, the last
    /// exception of a traceback, a panic with its location, an HTTP status,
    /// or else the last line of the output. `None` when it did not fail.
    pub fn reason(&self) -> Option<String> {
        if !self.failed {
            return None;
        }
        let rows: Vec<&str> = self
            .output
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.trim().is_empty())
            .collect();
        // A structured error wins over anything else in the output.
        if let Ok(value) = serde_json::from_str::<Value>(&self.output)
            && let Some(error) = value["error"].as_str()
        {
            let text = error
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or(error);
            return Some(truncate(text, 200));
        }
        let found = traceback(&rows)
            .or_else(|| rust_panic(&rows))
            .or_else(|| http(&rows))
            .or_else(|| rows.last().map(|line| line.trim_start().to_owned()))?;
        Some(truncate(&found, 200))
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
            Span::styled(if self.failed { "! " } else { "✓ " }, theme::fg(color)),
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

    /// The one line the summary level shows for this execution when it is not
    /// inside a success group: a failure, or one the user opened. The caller
    /// adds the reason of a failure below it.
    pub fn summary(&self, width: u16) -> Line<'static> {
        self.header(width)
    }

    /// The header, and for a failure its reason: the summary level shows a
    /// failure in at most two lines.
    fn summary_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = vec![self.summary(width)];
        if let Some(reason) = self.reason() {
            let room = usize::from(width).saturating_sub(usize::from(BAR_WIDTH) + 2);
            lines.push(Line::styled(
                format!("  {}", truncate(&reason, room)),
                theme::fg(self.color()),
            ));
        }
        separated(card(lines, self.color()))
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
            let tail: Vec<_> = self.output.lines().rev().take(5).collect();
            lines.extend(
                tail.into_iter()
                    .rev()
                    .map(|line| Line::styled(format!("  {line}"), theme::muted())),
            );
        }
        separated(card(lines, theme::palette().warn))
    }
}

impl Cell {
    /// The lines of the record at the level of `detail`. An execution with
    /// `open` is drawn at the light level whatever `detail` is, as one item
    /// the user opened on its own; every other record ignores `open`.
    pub fn lines(
        &self,
        width: u16,
        height: Option<u16>,
        detail: Detail,
        open: bool,
    ) -> Vec<Line<'static>> {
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
                sender,
                origin,
                images,
            } => {
                let label = theme::fg(theme::palette().violet).add_modifier(Modifier::BOLD);
                let mut lines: Vec<Line<'static>> = text
                    .lines()
                    .enumerate()
                    .map(|(index, line)| {
                        let prefix = if index == 0 {
                            Span::styled(format!("{} › ", sender.as_deref().unwrap_or("你")), label)
                        } else {
                            Span::raw("     ")
                        };
                        Line::from(vec![prefix, Span::raw(line.to_owned())])
                    })
                    .collect();
                if lines.is_empty() {
                    lines.push(Line::styled(
                        format!("{} ›", sender.as_deref().unwrap_or("你")),
                        label,
                    ));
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
            Self::Reasoning(text) => reasoning(text, if open { Detail::Full } else { detail }),
            Self::Changes(files) => changes(files, width, if open { Detail::Full } else { detail }),
            Self::Exec(exec) if open => exec.expanded(width, Detail::Light),
            Self::Exec(exec) if detail == Detail::Summary => exec.summary_lines(width),
            Self::Exec(exec) if detail == Detail::Folded => exec.folded(width),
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
            Self::WebSearch(event) => web_search_lines(event, width, detail),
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
    answer_rich(text, width, height, head, at, None).0
}

pub(super) fn answer_rich(
    text: &str,
    width: u16,
    height: Option<u16>,
    head: bool,
    at: &str,
    pics: Option<&super::pictures::Pictures>,
) -> (
    Vec<Line<'static>>,
    Vec<markdown::InlineRich>,
    Vec<markdown::InlineWanted>,
) {
    let (body, mut slots, mut requests) = markdown::render_rich(
        text.trim_end(),
        width.saturating_sub(BAR_WIDTH),
        height,
        pics,
    );
    let offset = if head { 2 } else { 1 };
    for slot in &mut slots {
        slot.line += offset;
    }
    for (line, _, _) in &mut requests {
        *line += offset;
    }
    let lines = if head {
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
    };
    (lines, slots, requests)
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

/// The style of the bar of a card line, and the spans without it.
fn split_bar<'a>(line: &'a Line<'static>) -> (Option<Style>, &'a [Span<'static>]) {
    match line.spans.first() {
        Some(first) if first.content == BAR => (Some(first.style), &line.spans[1..]),
        _ => (None, &line.spans[..]),
    }
}

fn first_line(code: &str) -> &str {
    code.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
}

/// The last line of a Python traceback that names an exception, as
/// `module.Type: message`. The line starts at the left margin, the part
/// before the colon is a dotted identifier whose last part ends in `Error`
/// or `Exception` (or any dotted name, as `builtins.ValueError:`), and the
/// message is whatever follows the colon.
fn traceback(rows: &[&str]) -> Option<String> {
    fn exception(line: &str) -> Option<(&str, &str)> {
        let (name, message) = line.trim_end().split_once(':')?;
        let name = name.trim();
        let parts: Vec<&str> = name.split('.').collect();
        let identifier = |part: &str| {
            let mut chars = part.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        let named = parts.last().is_some_and(|last| {
            last.ends_with("Error") || last.ends_with("Exception") || parts.len() > 1
        });
        (line.starts_with(|c: char| !c.is_whitespace())
            && parts.iter().all(|part| identifier(part))
            && named)
            .then_some((name, message.trim_start()))
    }
    rows.iter().rev().find_map(|line| {
        let (name, message) = exception(line)?;
        Some(if message.is_empty() {
            name.to_owned()
        } else {
            format!("{name}: {message}")
        })
    })
}

/// `panicked at file:line:col:` with the message on that line or the next
/// non-empty line, when the output holds a Rust panic.
fn rust_panic(rows: &[&str]) -> Option<String> {
    let index = rows.iter().position(|line| line.contains("panicked at"))?;
    let head = rows[index];
    let rest = head
        .split_once("panicked at ")
        .map_or(head, |(_, rest)| rest);
    let (place, message) = rest.split_once(':').unwrap_or((rest, ""));
    let message = message.trim();
    let message = if message.is_empty() {
        rows[index + 1..]
            .iter()
            .map(|line| line.trim())
            .find(|line| !line.is_empty())
            .unwrap_or("")
    } else {
        message
    };
    Some(if message.is_empty() {
        format!("panicked at {place}")
    } else {
        format!("panicked at {place}: {message}")
    })
}

/// The status code and the reason phrase of a line like `HTTP 503`,
/// `HTTP/1.1 503 Service Unavailable`, `status 503:` or `503 Service
/// Unavailable`, when the code is a client or server error.
fn http_status(line: &str) -> Option<(u16, Option<String>)> {
    let line = line.trim();
    let after = ["HTTP/1.1 ", "HTTP/2 ", "HTTP ", "status "]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        .unwrap_or(line);
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() != 3 {
        return None;
    }
    let code: u16 = digits.parse().ok()?;
    if !(400..600).contains(&code) {
        return None;
    }
    let reason = after
        .trim_start_matches(&digits)
        .trim_start_matches([' ', ':', '-'])
        .trim();
    // The reason phrase ends at punctuation that starts a body or a list.
    let reason = reason
        .split(['{', '(', ';', ','])
        .next()
        .unwrap_or("")
        .trim_end_matches(['.', ':'])
        .trim();
    let reason = (reason.starts_with(|c: char| c.is_ascii_alphabetic())).then(|| reason.to_owned());
    Some((code, reason))
}

/// `HTTP <code> <reason>` for the last status line of the output, followed
/// by the next line when it looks like a server message.
fn http(rows: &[&str]) -> Option<String> {
    let index = rows.iter().rposition(|line| http_status(line).is_some())?;
    let (code, reason) = http_status(rows[index])?;
    let mut text = match reason {
        Some(reason) => format!("HTTP {code} {reason}"),
        None => format!("HTTP {code}"),
    };
    if let Some(next) = rows.get(index + 1) {
        let next = next.trim();
        if (next.starts_with('{') || next.starts_with(|c: char| c.is_ascii_alphabetic()))
            && next.width() < 120
        {
            text.push(' ');
            text.push_str(next);
        }
    }
    Some(text)
}

fn truncate(text: &str, room: usize) -> String {
    if room == 0 {
        return String::new();
    }
    if text.width() <= room {
        return text.to_owned();
    }
    let mut used = 0;
    let mut out = String::new();
    let limit = room.saturating_sub(1);
    for character in text.chars() {
        let width = UnicodeWidthChar::width(character).unwrap_or(0);
        if used + width > limit {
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

#[derive(Clone, Copy, PartialEq)]
enum WrapKind {
    Space,
    Wide,
    Word,
}

fn wrap_kind(symbol: &str) -> WrapKind {
    match UnicodeWidthStr::width(symbol) {
        _ if symbol.chars().all(char::is_whitespace) => WrapKind::Space,
        2.. => WrapKind::Wide,
        _ => WrapKind::Word,
    }
}

/// The rows of `spans` wrapped at `width` columns. Words stay whole, a word
/// wider than a row is split, and a wide character never starts in the last
/// column. ratatui's own wrapping can place one there (a long run of Chinese
/// after a one-column word), and the terminal then wraps it onto the next row.
fn wrap_spans(spans: &[Span<'static>], line_style: Style, width: u16) -> Vec<Line<'static>> {
    let room = usize::from(width.max(1));
    let cells: Vec<(&str, Style)> = spans
        .iter()
        .flat_map(|span| span.styled_graphemes(Style::default()))
        .map(|grapheme| (grapheme.symbol, grapheme.style))
        .collect();
    let mut rows: Vec<Vec<(&str, Style)>> = vec![Vec::new()];
    let mut used = 0;
    let mut start = 0;
    while start < cells.len() {
        let first = wrap_kind(cells[start].0);
        let mut end = start + 1;
        while first != WrapKind::Wide && end < cells.len() && wrap_kind(cells[end].0) == first {
            end += 1;
        }
        let token = &cells[start..end];
        let wide: usize = token
            .iter()
            .map(|(symbol, _)| UnicodeWidthStr::width(*symbol))
            .sum();
        start = end;
        if used + wide <= room {
            rows.last_mut().unwrap().extend_from_slice(token);
            used += wide;
        } else if first == WrapKind::Space {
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
                let width = UnicodeWidthStr::width(symbol);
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
            Line::from(spans).style(line_style)
        })
        .collect()
}

/// How many rows a line takes when wrapped at `width`, without allocating.
pub fn wrapped_height(line: &Line<'static>, width: u16) -> u16 {
    let (bar, body) = split_bar(line);
    let width = if bar.is_some() {
        width.saturating_sub(BAR_WIDTH)
    } else {
        width
    };
    let room = usize::from(width.max(1));
    let mut iter = body
        .iter()
        .flat_map(|span| span.styled_graphemes(Style::default()))
        .peekable();
    let mut rows = 1usize;
    let mut used = 0usize;
    while let Some(first_grapheme) = iter.next() {
        let first = wrap_kind(first_grapheme.symbol);
        let mut token_width = UnicodeWidthStr::width(first_grapheme.symbol);
        let mut fresh_rows = 0usize;
        let mut fresh_used = token_width;
        if first != WrapKind::Wide {
            while let Some(next) = iter.peek() {
                if wrap_kind(next.symbol) != first {
                    break;
                }
                let sym = iter.next().unwrap().symbol;
                let w = UnicodeWidthStr::width(sym);
                token_width += w;
                if fresh_used > 0 && fresh_used + w > room {
                    fresh_rows += 1;
                    fresh_used = 0;
                }
                fresh_used += w;
            }
        }
        if used + token_width <= room {
            used += token_width;
        } else if first == WrapKind::Space {
            if used > 0 && iter.peek().is_some() {
                rows += 1;
                used = 0;
            }
        } else {
            if used > 0 {
                rows += 1;
            }
            rows += fresh_rows;
            used = fresh_used;
        }
    }
    u16::try_from(rows).unwrap_or(u16::MAX)
}

/// How many rows a line takes when it is wrapped at `width`.
pub fn height(line: &Line<'static>, width: u16) -> u16 {
    wrapped_height(line, width)
}

/// Draw one line into `area`, skipping the first `skip` wrapped rows. A card
/// line has its bar on every drawn row. With `left`, a code line is not
/// wrapped and is moved `left` columns instead. Returns how many rows were drawn.
pub fn draw_line(
    line: &Line<'static>,
    area: Rect,
    skip: usize,
    buffer: &mut Buffer,
    left: Option<u16>,
) -> u16 {
    if area.width == 0 || area.height == 0 {
        return 0;
    }
    let (bar, body) = split_bar(line);
    let mut body_area = area;
    if bar.is_some() {
        let cut = BAR_WIDTH.min(body_area.width);
        body_area.x += cut;
        body_area.width -= cut;
    }
    match left {
        Some(left) if markdown::is_code(line) => {
            if skip > 0 {
                return 0;
            }
            if let Some(style) = bar {
                buffer[(area.x, area.y)].set_symbol("┃").set_style(style);
            }
            Paragraph::new(Line::from(body.to_vec()).style(line.style))
                .scroll((0, left))
                .render(
                    Rect::new(body_area.x, body_area.y, body_area.width, 1),
                    buffer,
                );
            1
        }
        _ => {
            let mut drawn = 0u16;
            for (row, y) in wrap_spans(body, line.style, body_area.width)
                .into_iter()
                .skip(skip)
                .zip(body_area.top()..body_area.bottom())
            {
                if let Some(style) = bar {
                    buffer[(area.x, y)].set_symbol("┃").set_style(style);
                }
                row.render(Rect::new(body_area.x, y, body_area.width, 1), buffer);
                drawn += 1;
            }
            drawn
        }
    }
}

/// Draw lines into a buffer as wide as the terminal and as tall as they are
/// when wrapped, wrapping each line only once.
pub fn rows(lines: &[Line<'static>], width: u16) -> Buffer {
    let mut wrapped: Vec<(Option<Style>, Vec<Line<'static>>)> = Vec::with_capacity(lines.len());
    let mut total = 0usize;
    for line in lines {
        let (bar, body) = split_bar(line);
        let body_width = if bar.is_some() {
            width.saturating_sub(BAR_WIDTH)
        } else {
            width
        };
        let rows = wrap_spans(body, line.style, body_width);
        total += rows.len();
        wrapped.push((bar, rows));
    }
    let mut buffer = Buffer::empty(Rect::new(
        0,
        0,
        width,
        u16::try_from(total).unwrap_or(u16::MAX),
    ));
    let body_x = BAR_WIDTH.min(width);
    let mut y = 0u16;
    for (bar, line_rows) in wrapped {
        let (x, w) = if bar.is_some() {
            (body_x, width - body_x)
        } else {
            (0, width)
        };
        for row in line_rows {
            if y >= buffer.area.height {
                return buffer;
            }
            if let Some(style) = bar
                && width > 0
            {
                buffer[(0, y)].set_symbol("┃").set_style(style);
            }
            row.render(Rect::new(x, y, w, 1), &mut buffer);
            y += 1;
        }
    }
    buffer
}
