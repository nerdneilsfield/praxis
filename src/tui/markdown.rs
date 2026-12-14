//! Markdown for the conversation: which part of a streaming answer is closed,
//! and how a closed part looks.

use super::theme;
use pulldown_cmark::{Event, Options, Parser};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

/// Byte length of the part of `text` that no later text can change: all
/// top-level blocks (paragraph, list, code block, table, ...) except the last.
/// The last block may still be growing.
pub fn closed_prefix(text: &str) -> usize {
    let mut depth = 0usize;
    let mut last = 0;
    for (event, range) in Parser::new_ext(text, Options::all()).into_offset_iter() {
        match event {
            Event::Start(_) => {
                if depth == 0 {
                    last = range.start;
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            _ if depth == 0 => last = range.start,
            _ => {}
        }
    }
    last
}

/// Whether a rendered line belongs to a code block. Code lines fill their row
/// with a background and are the only lines that do.
pub fn is_code(line: &Line<'_>) -> bool {
    line.style.bg == Some(theme::CODE_BG)
}

/// Render markdown as styled lines: headings, quotes and code blocks are
/// shown by their style, without the `#`, `>` and fence characters.
pub fn render(text: &str, width: u16) -> Vec<Line<'static>> {
    let options = tui_markdown::Options::default().table_width(width.max(1));
    let mut in_code = false;
    let mut lines = Vec::new();
    for line in tui_markdown::from_str_with_options(text, &options).lines {
        let style = line.style;
        let mut spans = line
            .spans
            .into_iter()
            .map(|span| Span::styled(span.content.into_owned(), span.style))
            .collect::<Vec<_>>();
        let first = spans.first().map_or("", |span| span.content.as_ref());
        if spans.len() == 1 && first.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            for span in &mut spans {
                span.style.bg = None;
            }
            spans.insert(0, Span::raw("  "));
            lines.push(Line::from(spans).style(Style::default().bg(theme::CODE_BG)));
            continue;
        }
        if first.len() <= 7 && first.ends_with(' ') && first.trim_end().bytes().all(|b| b == b'#') {
            spans.remove(0);
            lines.push(Line::from(spans).style(style.add_modifier(Modifier::BOLD)));
            continue;
        }
        if first == ">" {
            spans[0] = Span::styled("│", theme::muted());
        }
        lines.push(Line::from(spans).style(style));
    }
    lines
}
