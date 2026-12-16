//! Markdown for the conversation: which part of a streaming answer is closed,
//! and how a closed part looks.

use super::{chart, theme};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

/// Byte length of the part of `text` that no later text can change: all
/// top-level blocks (paragraph, list, code block, table, ...) except the last.
/// The last block may still be growing.
pub fn closed_prefix(text: &str) -> usize {
    let mut depth = 0usize;
    let mut last = 0;
    // A table pulldown-cmark has already ended may still take body rows:
    // while a lone `|` sits right after it, the parser reads that line as a
    // new paragraph, but the finished text has it as the table's next row.
    // Cutting there would commit a header-only table and leave the rows as
    // one paragraph, so hold the boundary at the table instead.
    let mut after_table = false;
    for (event, range) in Parser::new_ext(text, Options::all()).into_offset_iter() {
        let continues = after_table && text[range.start..].trim_start().starts_with('|');
        match event {
            Event::Start(Tag::Table(..)) => {
                if depth == 0 {
                    last = range.start;
                    after_table = false;
                }
                depth += 1;
            }
            Event::Start(_) => {
                if depth == 0 && !continues {
                    last = range.start;
                    after_table = false;
                }
                depth += 1;
            }
            Event::End(TagEnd::Table) => {
                depth -= 1;
                if depth == 0 {
                    after_table = true;
                }
            }
            Event::End(_) => depth -= 1,
            _ if depth == 0 && !continues => {
                last = range.start;
                after_table = false;
            }
            _ => {}
        }
    }
    last
}

/// Whether a rendered line belongs to a code block. Code lines fill their row
/// with a background and are the only lines that do.
pub fn is_code(line: &Line<'_>) -> bool {
    line.style.bg == Some(theme::code_bg())
}

/// Replace math and mermaid diagrams by Unicode text, so that the markdown
/// renderer below only sees plain text and code blocks. Inline math becomes
/// text when it fits on one row; display math and diagrams become code blocks.
/// Anything that does not render, or is wider than `width`, stays as written.
fn typeset(text: &str, width: u16) -> (String, Vec<Vec<Line<'static>>>) {
    let room = usize::from(width).saturating_sub(2);
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut diagram: Option<(String, String)> = None;
    let mut charts = Vec::new();
    // Replacements are fenced blocks without the `>` or list indent, so they
    // are only made at the top level.
    let mut depth = 0usize;
    for (event, range) in Parser::new_ext(text, Options::all()).into_offset_iter() {
        match event {
            Event::Start(Tag::BlockQuote(..) | Tag::List(_)) => depth += 1,
            Event::End(TagEnd::BlockQuote(..) | TagEnd::List(_)) => depth -= 1,
            Event::InlineMath(source) => {
                if let Some(row) = math(&source).filter(|math| !math.contains('\n')) {
                    let escaped = row
                        .chars()
                        .flat_map(|c| {
                            c.is_ascii_punctuation()
                                .then_some('\\')
                                .into_iter()
                                .chain([c])
                        })
                        .collect();
                    edits.push((range, escaped));
                }
            }
            Event::DisplayMath(source) if depth == 0 => {
                if let Some(math) = math(&source) {
                    edits.push((range, fenced(math.lines(), "\n\n")));
                }
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))
                if matches!(
                    info.split_whitespace().next(),
                    Some("mermaid" | "vega-lite" | "vegalite")
                ) =>
            {
                let kind = info.split_whitespace().next().unwrap_or_default();
                diagram = Some((kind.to_owned(), String::new()));
            }
            Event::Text(code) if let Some((_, source)) = &mut diagram => source.push_str(&code),
            Event::End(TagEnd::CodeBlock) if let Some((kind, source)) = diagram.take() => {
                if depth > 0 {
                    continue;
                }
                if let Some(drawn) = chart_lines(&kind, &source, room) {
                    edits.push((
                        range,
                        fenced(
                            [format!("{CHART}{}", charts.len()).as_str()].into_iter(),
                            "",
                        ),
                    ));
                    charts.push(drawn);
                } else if kind == "mermaid"
                    && let Some(art) = diagram_art(&source, room)
                {
                    edits.push((range, fenced(art.lines(), "")));
                }
            }
            _ => {}
        }
    }
    let mut text = text.to_owned();
    for (range, replacement) in edits.into_iter().rev() {
        text.replace_range(range, &replacement);
    }
    (text, charts)
}

/// Every frame lays out the whole history again, so rendered math and
/// diagrams are remembered by what they were made from. The map is dropped
/// when it grows large.
static RENDERED: LazyLock<Mutex<HashMap<Key, Option<Rendered>>>> = LazyLock::new(Default::default);

/// Math or diagram, its source, and the room it was fitted to.
type Key = (Kind, String, usize);

#[derive(Clone, PartialEq, Eq, Hash)]
enum Kind {
    Math,
    Diagram,
    Chart,
}

#[derive(Clone)]
enum Rendered {
    Text(String),
    Lines(Vec<Line<'static>>),
}

fn remembered(key: Key, render: impl FnOnce() -> Option<Rendered>) -> Option<Rendered> {
    let mut map = RENDERED.lock().unwrap();
    if let Some(done) = map.get(&key) {
        return done.clone();
    }
    let done = render();
    if map.len() >= 512 {
        map.clear();
    }
    map.insert(key, done.clone());
    done
}

fn math(source: &str) -> Option<String> {
    let Rendered::Text(math) = remembered((Kind::Math, source.to_owned(), 0), || {
        let math = mdwright_latex::render_unicode_math(source).ok()?;
        Some(Rendered::Text(math.lines().join("\n")))
    })?
    else {
        return None;
    };
    Some(math)
}

fn diagram_art(source: &str, room: usize) -> Option<String> {
    let Rendered::Text(art) = remembered((Kind::Diagram, source.to_owned(), room), || {
        let art = mermaid_text::render_with_width(source, Some(room)).ok()?;
        art.lines()
            .all(|row| Span::raw(row).width() <= room)
            .then_some(Rendered::Text(art))
    })?
    else {
        return None;
    };
    Some(art)
}

/// Marks the code block that stands for the chart with that number.
const CHART: &str = "\u{e000}chart-";

fn chart_lines(kind: &str, source: &str, room: usize) -> Option<Vec<Line<'static>>> {
    let Rendered::Lines(lines) = remembered((Kind::Chart, source.to_owned(), room), || {
        chart::render(kind, source, room).map(Rendered::Lines)
    })?
    else {
        return None;
    };
    Some(lines)
}

fn fenced<'a>(rows: impl Iterator<Item = &'a str>, margin: &str) -> String {
    let body = rows.map(str::trim_end).collect::<Vec<_>>().join("\n");
    format!("{margin}```\n{body}\n```\n{margin}")
}

/// Render markdown as styled lines: headings, quotes and code blocks are
/// shown by their style, without the `#`, `>` and fence characters.
pub fn render(text: &str, width: u16) -> Vec<Line<'static>> {
    let options = tui_markdown::Options::default()
        .table_width(width.max(1))
        .code_theme(theme::code_theme());
    let (text, charts) = typeset(text, width);
    let mut in_code = false;
    let mut lines = Vec::new();
    for line in tui_markdown::from_str_with_options(&text, &options).lines {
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
        let content: String = spans.iter().map(|span| span.content.as_ref()).collect();
        if in_code
            && let Some(drawn) = content
                .strip_prefix(CHART)
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| charts.get(n))
        {
            for row in drawn {
                let mut spans = row.spans.clone();
                spans.insert(0, Span::raw("  "));
                lines.push(Line::from(spans).style(row.style.bg(theme::code_bg())));
            }
            continue;
        }
        if in_code {
            for span in &mut spans {
                span.style.bg = None;
            }
            spans.insert(0, Span::raw("  "));
            lines.push(Line::from(spans).style(Style::default().bg(theme::code_bg())));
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

#[cfg(test)]
mod tests {
    use super::render;

    fn text(markdown: &str, width: u16) -> String {
        render(markdown, width)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_streaming_table_commits_only_after_it_closes() {
        use super::closed_prefix;
        let full = "说明\n\n| 名称 | 数量 |\n| --- | --- |\n| 10_9_77380393650 | 4 |\n| 11_10_77380393651 | 5 |\n\n结束\n";
        let start = full.find('|').unwrap();
        let end = full.find("结束").unwrap();
        let mut committed = 0;
        let mut chunks = Vec::new();
        let mut ends: Vec<usize> = full.char_indices().map(|(at, _)| at).collect();
        ends.push(full.len());
        for n in ends {
            let closed = closed_prefix(&full[committed..n]);
            if closed > 0 {
                let boundary = committed + closed;
                // A boundary inside the table would render the header alone and
                // leave the body rows as one paragraph.
                assert!(
                    boundary <= start || boundary >= end,
                    "committed into the table: n={n} boundary={boundary}"
                );
                chunks.push(full[committed..boundary].to_owned());
                committed = boundary;
            }
        }
        assert!(committed >= end, "the table never committed whole");
        let streamed = chunks
            .iter()
            .map(|chunk| text(chunk, 60))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(streamed.contains("└"), "{streamed}");
        assert!(!streamed.contains("| 10_9_77380393650 | 4 |"), "{streamed}");
    }

    #[test]
    fn a_chart_in_a_quote_or_a_forged_marker_does_not_leak_or_panic() {
        let quoted = "> ```mermaid\n> pie\n>   \"A\" : 60\n>   \"B\" : 40\n> ```\n";
        assert!(!text(quoted, 60).contains('\u{e000}'));
        assert!(!text("```\n\u{e000}chart-7\n```\n", 60).is_empty());
    }

    #[test]
    fn math_and_mermaid_become_unicode_text() {
        let markdown = "Inline: $x^2 + \\alpha_1 * 2$ and $\\mathbb{R}$, `$x^2$`.\n\n$$\n\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}\n$$\n\n```mermaid\ngraph LR\n  A[Start] --> B[End]\n```\n";
        insta::assert_snapshot!("math_and_mermaid", text(markdown, 60));
        // Too narrow for the diagram: the source block stays.
        assert!(text(markdown, 12).contains("graph LR"));
    }
}
