//! Markdown for the conversation: which part of a streaming answer is closed,
//! and how a closed part looks.

use super::{
    chart, latex_image,
    pictures::{Pictures, RichRequest},
    theme, vector_diagram,
};
use crate::images::ImageRef;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use std::{
    borrow::Cow,
    collections::HashMap,
    ops::Range,
    sync::{Arc, LazyLock, Mutex},
};
use unicode_width::UnicodeWidthStr;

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

/// Replace math and mermaid diagrams by markers or inline Unicode text, so
/// that the markdown renderer below only sees plain text, code blocks, and
/// private rich-media placeholders. Math is written `$…$`, `$$…$$`, `\(…\)`,
/// `\[…\]` or in a `math` or `katex` block. Inline math stays on one text row;
/// top-level display math and diagrams become private markers rendered either
/// as images (when a graphics protocol is active) or as themed text fallbacks.
fn typeset(text: &str) -> (Cow<'_, str>, Vec<Diagram>, Vec<String>) {
    if !may_have_rich(text) {
        return (Cow::Borrowed(text), Vec::new(), Vec::new());
    }
    let text = dollars(text);
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut diagram: Option<(String, String)> = None;
    let mut fence: Option<String> = None;
    let mut charts = Vec::new();
    let mut math_blocks = Vec::new();
    // Replacements are fenced blocks without the `>` prefix or the list
    // indent, so they are only made at the top level.
    let mut depth = 0usize;
    for (event, range) in Parser::new_ext(&text, Options::all()).into_offset_iter() {
        match event {
            Event::Start(Tag::BlockQuote(..) | Tag::List(_)) => depth += 1,
            Event::End(TagEnd::BlockQuote(..) | TagEnd::List(_)) => depth -= 1,
            Event::InlineMath(source) => edits.push((range, escaped(&math(&source, true)))),
            Event::DisplayMath(source) if depth == 0 => {
                edits.push((
                    range,
                    fenced(
                        [format!("{MATH}{}", math_blocks.len()).as_str()].into_iter(),
                        "\n\n",
                    ),
                ));
                math_blocks.push(source.into_string());
            }
            Event::DisplayMath(source) => edits.push((range, escaped(&math(&source, true)))),
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))
                if matches!(info.split_whitespace().next(), Some("math" | "katex")) =>
            {
                fence = Some(String::new());
            }
            Event::Text(code) if let Some(source) = &mut fence => source.push_str(&code),
            Event::End(TagEnd::CodeBlock) if let Some(source) = fence.take() => {
                if depth == 0 {
                    edits.push((
                        range,
                        fenced(
                            [format!("{MATH}{}", math_blocks.len()).as_str()].into_iter(),
                            "",
                        ),
                    ));
                    math_blocks.push(source);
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
                edits.push((
                    range,
                    fenced(
                        [format!("{CHART}{}", charts.len()).as_str()].into_iter(),
                        "",
                    ),
                ));
                charts.push(Diagram { kind, source });
            }
            _ => {}
        }
    }
    if edits.is_empty() {
        return (text, charts, math_blocks);
    }
    let mut text = text.into_owned();
    for (range, replacement) in edits.into_iter().rev() {
        text.replace_range(range, &replacement);
    }
    (Cow::Owned(text), charts, math_blocks)
}

/// Every frame lays out the whole history again, so rendered math and
/// diagrams are remembered by what they were made from with a bounded LRU.
const RENDERED_CAP: usize = 512;

#[derive(Default)]
struct RenderedCache {
    entries: HashMap<Key, (u64, Option<Rendered>)>,
    tick: u64,
}

static RENDERED: LazyLock<Mutex<RenderedCache>> = LazyLock::new(Default::default);

/// Math or diagram, its source, and the room it was fitted to.
type Key = (Kind, String, usize);

#[derive(Clone, PartialEq, Eq, Hash)]
enum Kind {
    Math,
    Chart,
    Mermaid,
}

#[derive(Clone)]
enum Rendered {
    Text(Arc<str>),
    Lines(Result<Arc<[Line<'static>]>, String>),
}

fn remembered(key: Key, render: impl FnOnce() -> Option<Rendered>) -> Option<Rendered> {
    {
        let mut guard = RENDERED.lock().unwrap();
        let cache = &mut *guard;
        if let Some(entry) = cache.entries.get_mut(&key) {
            cache.tick = cache.tick.wrapping_add(1);
            entry.0 = cache.tick;
            return entry.1.clone();
        }
    }
    let done = render();
    let mut guard = RENDERED.lock().unwrap();
    let cache = &mut *guard;
    if cache.entries.len() >= RENDERED_CAP
        && !cache.entries.contains_key(&key)
        && let Some(oldest) = cache
            .entries
            .iter()
            .min_by_key(|(_, (used, _))| *used)
            .map(|(k, _)| k.clone())
    {
        cache.entries.remove(&oldest);
    }
    cache.tick = cache.tick.wrapping_add(1);
    let tick = cache.tick;
    cache.entries.insert(key, (tick, done.clone()));
    done
}

/// Preserve the source when a selection spans exactly one rendered formula.
pub fn formula_source(text: &str, selection: &str) -> Option<String> {
    let source = dollars(text);
    let selected = selection
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n");
    if selected.is_empty() {
        return None;
    }
    let mut fence = None;
    let mut found = None;
    for (event, range) in Parser::new_ext(&source, Options::all()).into_offset_iter() {
        let (multi, single, original) = match event {
            Event::InlineMath(s) => (math(&s, true), String::new(), source[range].to_owned()),
            Event::DisplayMath(s) => (math(&s, false), math(&s, true), source[range].to_owned()),
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))
                if matches!(info.split_whitespace().next(), Some("math" | "katex")) =>
            {
                fence = Some(String::new());
                continue;
            }
            Event::Text(code) if let Some(content) = &mut fence => {
                content.push_str(&code);
                continue;
            }
            Event::End(TagEnd::CodeBlock) if let Some(content) = fence.take() => (
                math(&content, false),
                math(&content, true),
                content.trim_end().to_owned(),
            ),
            _ => continue,
        };
        let matches = multi.trim().lines().map(str::trim).eq(selected.lines())
            || (!single.is_empty() && single.trim().lines().map(str::trim).eq(selected.lines()));
        if matches {
            if found.as_ref().is_some_and(|old| old != &original) {
                return None;
            }
            found = Some(original);
        }
    }
    found
}

/// Math as Unicode text. mdwright lays it out, with font commands it does
/// not take turned into Unicode letters first when it refuses them; what it
/// still cannot lay out, and laid-out math asked for on one row, becomes one
/// row with each command replaced by its symbol (unicodeit).
fn math(source: &str, inline: bool) -> String {
    let key = (Kind::Math, source.to_owned(), usize::from(inline));
    let rendered = remembered(key, || {
        let source = tidy(source);
        let laid = mdwright_latex::render_unicode_math(&source)
            .or_else(|_| mdwright_latex::render_unicode_math(&letters(&source)))
            .ok()
            .map(|math| math.lines().join("\n"))
            .filter(|math| !inline || !math.contains('\n'));
        let row = || {
            let words: Vec<&str> = source.split_whitespace().collect();
            unicodeit::replace(&letters(&flat(&words.join(" ")))).replace("\\ ", " ")
        };
        Some(Rendered::Text(Arc::from(laid.unwrap_or_else(row))))
    });
    match rendered {
        Some(Rendered::Text(math)) => math.as_ref().to_owned(),
        _ => source.to_owned(),
    }
}

/// Font commands as what they stand for: Unicode letters for `\mathbb` and
/// its kin, the bare argument for `\text`, `\mathrm` and `\operatorname`.
fn letters(source: &str) -> String {
    const STYLED: [&str; 8] = [
        "mathbb", "mathcal", "mathscr", "mathfrak", "mathbf", "mathsf", "mathtt", "mathit",
    ];
    const BOLD: [&str; 2] = ["boldsymbol", "bm"];
    const PLAIN: [&str; 8] = [
        "text",
        "textrm",
        "textit",
        "textbf",
        "textsf",
        "mathrm",
        "operatorname",
        "mbox",
    ];
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let name = &after[..after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len())];
        let tail = &after[name.len()..];
        let argument = group(tail);
        match argument {
            Some((argument, _)) if STYLED.contains(&name) || BOLD.contains(&name) => {
                let style = if BOLD.contains(&name) { "mathbf" } else { name };
                for c in argument.chars().filter(|c| !c.is_whitespace()) {
                    out.push_str(&unicodeit::replace(&format!("\\{style}{{{c}}}")));
                }
            }
            Some((argument, _)) if PLAIN.contains(&name) => {
                out.push_str(&argument.replace(' ', "\\ "));
            }
            _ => {
                out.push('\\');
                out.push_str(name);
                rest = tail;
                continue;
            }
        }
        rest = argument.map_or(tail, |(_, after)| after);
    }
    out.push_str(rest);
    out
}

/// Math laid out on one row: fractions as `a/b`, roots as `√x` and
/// operators such as `\lim` as their names, which unicodeit would misread.
fn flat(source: &str) -> String {
    const OPERATORS: [&str; 26] = [
        "lim", "liminf", "limsup", "log", "ln", "lg", "exp", "sin", "cos", "tan", "sinh", "cosh",
        "tanh", "arcsin", "arccos", "arctan", "max", "min", "sup", "inf", "det", "arg", "deg",
        "gcd", "dim", "ker",
    ];
    let bracket = |part: &str| {
        let part = flat(part);
        if part.chars().count() > 1 {
            format!("({part})")
        } else {
            part
        }
    };
    let symbol = |name: &str| match name {
        "to" | "rightarrow" => Some("→"),
        "Rightarrow" => Some("⇒"),
        "leftarrow" | "Leftarrow" => Some("←"),
        "leftrightarrow" | "Leftrightarrow" => Some("↔"),
        "infty" => Some("∞"),
        "le" | "leq" => Some("≤"),
        "ge" | "geq" => Some("≥"),
        "neq" | "ne" => Some("≠"),
        "approx" => Some("≈"),
        "equiv" => Some("≡"),
        "times" => Some("×"),
        "cdot" => Some("·"),
        "pm" => Some("±"),
        "mp" => Some("∓"),
        "in" => Some("∈"),
        "notin" => Some("∉"),
        "subset" => Some("⊂"),
        "subseteq" => Some("⊆"),
        "cup" => Some("∪"),
        "cap" => Some("∩"),
        "forall" => Some("∀"),
        "exists" => Some("∃"),
        "partial" => Some("∂"),
        "nabla" => Some("∇"),
        "sum" => Some("∑"),
        "prod" => Some("∏"),
        "int" => Some("∫"),
        "oint" => Some("∮"),
        "ldots" | "cdots" | "dots" => Some("…"),
        "land" => Some("∧"),
        "lor" => Some("∨"),
        "propto" => Some("∝"),
        "parallel" => Some("∥"),
        "perp" => Some("⊥"),
        "angle" => Some("∠"),
        "degree" => Some("°"),
        "therefore" => Some("∴"),
        "because" => Some("∵"),
        "prime" => Some("′"),
        "alpha" => Some("α"),
        "beta" => Some("β"),
        "gamma" => Some("γ"),
        "delta" => Some("δ"),
        "theta" => Some("θ"),
        "lambda" => Some("λ"),
        "mu" => Some("μ"),
        "pi" => Some("π"),
        "sigma" => Some("σ"),
        "phi" => Some("φ"),
        "omega" => Some("ω"),
        _ => None,
    };
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let name = &after[..after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len())];
        let tail = &after[name.len()..];
        rest = match name {
            "frac" | "dfrac" | "tfrac"
                if let Some((top, after)) = tex_arg(tail)
                    && let Some((bottom, after)) = tex_arg(after) =>
            {
                out.push_str(&format!("{}/{}", bracket(top), bracket(bottom)));
                after
            }
            "sqrt" if let Some((body, after)) = tex_arg(tail) => {
                out.push_str(&format!("√{}", bracket(body)));
                after
            }
            "left" | "right" => {
                let after = tail.trim_start();
                after.strip_prefix('.').unwrap_or(after)
            }
            "displaystyle" | "textstyle" | "scriptstyle" | "limits" | "nolimits" | "bigl"
            | "bigr" | "Bigl" | "Bigr" => tail.trim_start(),
            "vec" if let Some((body, after)) = tex_arg(tail) => {
                out.push_str(&format!("⃗{}", bracket(body)));
                after
            }
            _ if OPERATORS.contains(&name) => {
                out.push_str(name);
                if !tail.starts_with(['_', '^']) {
                    out.push(' ');
                }
                tail
            }
            _ if let Some(symbol) = symbol(name) => {
                out.push_str(symbol);
                tail
            }
            _ => {
                out.push('\\');
                out.push_str(name);
                tail
            }
        };
    }
    out.push_str(rest);
    out
}

/// What mdwright misreads, written the way it reads it: spacing commands as
/// the space it keeps (`\,` would print as a comma, `\quad` not at all) and
/// a root over more than one symbol with brackets, as it draws no bar.
fn tidy(source: &str) -> String {
    let source = [
        ("\\qquad", "\\ \\ "),
        ("\\quad", "\\ "),
        ("\\,", " "),
        ("\\;", " "),
        ("\\:", " "),
        ("\\!", ""),
    ]
    .iter()
    .fold(source.to_owned(), |source, (from, to)| {
        source.replace(from, to)
    });
    let source = brace_unbraced_fracs(&source);
    let mut out = String::with_capacity(source.len());
    let mut rest = source.as_str();
    while let Some(at) = rest.find("\\sqrt{") {
        let Some((body, after)) = group(&rest[at + 5..]) else {
            break;
        };
        out.push_str(&rest[..at + 5]);
        if body.chars().filter(|c| !c.is_whitespace()).count() > 1 {
            out.push_str(&format!("{{({})}}", tidy(body)));
        } else {
            out.push_str(&format!("{{{body}}}"));
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Normalize unbraced `\frac1n`, `\frac1{n}`, or `\frac{1}n` so both
/// `mdwright_latex` and `flat` see braced numerator and denominator.
fn brace_unbraced_fracs(source: &str) -> String {
    if !source.contains("frac") {
        return source.to_owned();
    }
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let name = &after[..after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len())];
        let tail = &after[name.len()..];
        if matches!(name, "frac" | "dfrac" | "tfrac")
            && let Some((top, after_top)) = tex_arg(tail)
            && let Some((bottom, after_bottom)) = tex_arg(after_top)
        {
            out.push('\\');
            out.push_str(name);
            out.push('{');
            out.push_str(top);
            out.push_str("}{");
            out.push_str(bottom);
            out.push('}');
            rest = after_bottom;
            continue;
        }
        out.push('\\');
        out.push_str(name);
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// A TeX argument: braced `{...}`, a single control sequence `\cmd`, or one char.
fn tex_arg(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if trimmed.starts_with('{') {
        return group(trimmed);
    }
    if let Some(after) = trimmed.strip_prefix('\\') {
        let len = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len());
        let end = if len == 0 {
            after.chars().next()?.len_utf8()
        } else {
            len
        };
        return Some((&trimmed[..1 + end], &after[end..]));
    }
    let ch = trimmed.chars().next()?;
    let len = ch.len_utf8();
    Some((&trimmed[..len], &trimmed[len..]))
}

/// The braced group `text` starts with, and the text after it.
fn group(text: &str) -> Option<(&str, &str)> {
    let body = text.strip_prefix('{')?;
    let mut depth = 0usize;
    for (at, c) in body.char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => return Some((&body[..at], &body[at + 1..])),
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// `\[…\]` and `\(…\)`, the delimiters KaTeX also takes, written as `$$…$$`
/// and `$…$` so that the parser sees math. Code and math are left alone.
fn dollars(text: &str) -> Cow<'_, str> {
    if !text.contains("\\[") && !text.contains("\\(") {
        return Cow::Borrowed(text);
    }
    let kept: Vec<Range<usize>> = Parser::new_ext(text, Options::all())
        .into_offset_iter()
        .filter(|(event, _)| {
            matches!(
                event,
                Event::Code(_)
                    | Event::Start(Tag::CodeBlock(_))
                    | Event::InlineMath(_)
                    | Event::DisplayMath(_)
            )
        })
        .map(|(_, range)| range)
        .collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(open) = ["\\[", "\\("]
        .iter()
        .filter_map(|open| text[at..].find(open))
        .min()
        .map(|found| at + found)
    {
        let (close, mark) = if text[open..].starts_with("\\[") {
            ("\\]", "$$")
        } else {
            ("\\)", "$")
        };
        let end = text[open + 2..].find(close).map(|found| open + 2 + found);
        // Neither delimiter may sit in code or math, nor may the span cross it.
        let Some(end) = end.filter(|end| {
            !kept
                .iter()
                .any(|range| range.start < end + 2 && open < range.end)
        }) else {
            out.push_str(&text[at..open + 2]);
            at = open + 2;
            continue;
        };
        out.push_str(&text[at..open]);
        out.push_str(mark);
        out.push_str(text[open + 2..end].trim());
        out.push_str(mark);
        at = end + 2;
    }
    out.push_str(&text[at..]);
    Cow::Owned(out)
}

/// Text that the markdown parser shows as written.
fn escaped(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            c.is_ascii_punctuation()
                .then_some('\\')
                .into_iter()
                .chain([c])
        })
        .collect()
}

fn diagram_lines(source: &str, width: usize) -> Result<Vec<Line<'static>>, String> {
    if let Some(lines) = sequence_diagram_lines(source, width) {
        return Ok(lines);
    }
    // Fit the viewport around the drawing. Constraining node layout can
    // overlap long labels and lose the right side of a branch.
    let gap = if width < 60 { 1 } else { 2 };
    let options = mermaid_text::RenderOptions {
        gaps_override: Some((gap, gap)),
        ..Default::default()
    };
    let art = mermaid_text::render_with_options(source, &options).map_err(|e| e.to_string())?;
    if art.trim().is_empty() {
        return Err("图表为空".into());
    }
    let indent = art
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    let mut lines: Vec<Line<'static>> = art
        .lines()
        .map(|line| Line::raw(line.get(indent..).unwrap_or_default().trim_end().to_owned()))
        .collect();
    if width < 50 {
        if let Some(summary) = mermaid_semantic_summary(source) {
            lines.insert(0, Line::styled(summary, theme::muted()));
        }
        let hidden = lines.len().saturating_sub(12);
        let mut clipped = Vec::with_capacity(lines.len().min(12) + 1);
        let max = width.max(12);
        let mut truncated_width = false;
        for line in lines.into_iter().take(12) {
            if line.width() <= max {
                clipped.push(line);
            } else {
                truncated_width = true;
                let mut text = String::new();
                let mut used = 0;
                for ch in line.to_string().chars() {
                    let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
                    if used + w + 1 > max {
                        break;
                    }
                    used += w;
                    text.push(ch);
                }
                text.push('…');
                clipped.push(Line::raw(text));
            }
        }
        if hidden > 0 {
            clipped.push(Line::styled(
                format!("… 其余 {hidden} 行，展开查看完整图"),
                theme::muted(),
            ));
        } else if truncated_width {
            clipped.push(Line::styled("… 窄屏截断，Ctrl+X m 展开", theme::muted()));
        }
        lines = clipped;
    }
    Ok(lines)
}

fn sequence_diagram_lines<'a>(source: &'a str, width: usize) -> Option<Vec<Line<'static>>> {
    if !source.trim_start().starts_with("sequenceDiagram") {
        return None;
    }
    enum SeqEntry<'a> {
        Message {
            from: &'a str,
            arrow: &'static str,
            to: &'a str,
            body: &'a str,
        },
        Structure(&'a str),
    }
    let mut participants = Vec::<(&str, &str)>::new();
    let mut entries = Vec::<SeqEntry<'_>>::new();
    let mut has_message = false;
    for raw in source.lines().skip(1) {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("participant ")
            .or_else(|| line.strip_prefix("actor "))
        {
            let (id, label) = rest
                .split_once(" as ")
                .map_or((rest.trim(), rest.trim()), |(id, label)| {
                    (id.trim(), label.trim())
                });
            if !participants.iter().any(|(known, _)| *known == id) {
                participants.push((id, label));
            }
            continue;
        }
        let arrows = ["-->>", "--x", "-)", "->>", "->", "-->", "-x"];
        if let Some((at, arrow)) = arrows
            .iter()
            .filter_map(|arrow| line.find(arrow).map(|at| (at, *arrow)))
            .min_by_key(|(at, _)| *at)
        {
            let from = line[..at].trim();
            let rest = &line[at + arrow.len()..];
            let (to, body) = rest
                .split_once(':')
                .map_or((rest.trim(), ""), |(to, body)| (to.trim(), body.trim()));
            if !from.is_empty() && !to.is_empty() {
                for id in [from, to] {
                    if !participants.iter().any(|(known, _)| *known == id) {
                        participants.push((id, id));
                    }
                }
                entries.push(SeqEntry::Message {
                    from,
                    arrow,
                    to,
                    body,
                });
                has_message = true;
                continue;
            }
        }
        if matches!(
            line.split_whitespace().next(),
            Some("loop" | "alt" | "else" | "opt" | "par" | "and" | "critical" | "break" | "end")
        ) || line.starts_with("Note ")
        {
            entries.push(SeqEntry::Structure(line));
        }
    }
    if participants.is_empty() || !has_message {
        return None;
    }
    let label = |id: &'a str| -> &'a str {
        participants
            .iter()
            .find(|(known, _)| *known == id)
            .map_or(id, |(_, label)| *label)
    };
    let max_participant = participants
        .iter()
        .map(|(_, label)| label.width())
        .max()
        .unwrap_or(1)
        .min(18);
    let mut lines = vec![Line::styled(
        format!(
            "参与者 {}",
            participants
                .iter()
                .map(|(_, label)| fit_sequence(label, max_participant))
                .collect::<Vec<_>>()
                .join(" · ")
        ),
        theme::muted(),
    )];
    let narrow = width < 72;
    for entry in entries {
        match entry {
            SeqEntry::Structure(item) => {
                if item.starts_with("Note ") {
                    lines.push(Line::styled(
                        fit_sequence(item, width.max(16)),
                        theme::muted(),
                    ));
                } else {
                    lines.push(Line::styled(
                        format!("┄ {}", fit_sequence(item, width.saturating_sub(2).max(8))),
                        theme::muted(),
                    ));
                }
            }
            SeqEntry::Message {
                from,
                arrow,
                to,
                body,
            } => {
                let from = fit_sequence(label(from), max_participant);
                let to = fit_sequence(label(to), max_participant);
                let arrow = match arrow {
                    "-->>" | "->>" => "──▶",
                    "--x" | "-x" => "──✕",
                    "-)" => "──➜",
                    _ => "──▶",
                };
                if narrow {
                    lines.push(Line::raw(format!("{from} {arrow} {to}")));
                    if !body.is_empty() {
                        lines.push(Line::raw(format!(
                            "  {}",
                            fit_sequence(body, width.saturating_sub(2).max(8))
                        )));
                    }
                } else {
                    let middle = format!("{from} {arrow} {to}");
                    let body_width = width.saturating_sub(middle.width() + 3);
                    lines.push(Line::raw(format!(
                        "{middle}  {}",
                        fit_sequence(body, body_width.max(8))
                    )));
                }
            }
        }
    }
    Some(lines)
}

fn fit_sequence(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let char_width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
        if used + char_width + 1 > width {
            break;
        }
        used += char_width;
        out.push(ch);
    }
    out.push('…');
    out
}

fn mermaid_semantic_summary(source: &str) -> Option<String> {
    let kind = super::diagram::detect_mermaid(source)?;
    if matches!(kind, mermaid_text::detect::DiagramKind::Flowchart) {
        let mut nodes = Vec::with_capacity(5);
        'lines: for line in source.lines() {
            let mut rest = line;
            while let Some(open) = rest.find(['[', '(', '{']) {
                let close = match rest.as_bytes()[open] {
                    b'[' => ']',
                    b'(' => ')',
                    b'{' => '}',
                    _ => unreachable!(),
                };
                let Some(end) = rest[open + 1..].find(close) else {
                    break;
                };
                let label = rest[open + 1..open + 1 + end].trim();
                if !label.is_empty() && !nodes.contains(&label) {
                    nodes.push(label);
                    if nodes.len() == 5 {
                        break 'lines;
                    }
                }
                rest = &rest[open + 1 + end + 1..];
            }
        }
        if !nodes.is_empty() {
            return Some(format!("节点 {}", nodes.join(" / ")));
        }
    }
    None
}

/// Marks the code block that stands for the chart or display math with that number.
const CHART: &str = "\u{e000}chart-";
const MATH: &str = "\u{e000}math-";

pub struct InlineRich {
    pub line: usize,
    pub image: ImageRef,
}

pub struct Diagram {
    pub(super) kind: String,
    pub source: String,
}

pub fn may_have_diagram(text: &str) -> bool {
    text.contains("mermaid") || text.contains("vega")
}

pub fn may_have_rich(text: &str) -> bool {
    text.contains('$')
        || text.contains("\\(")
        || text.contains("\\[")
        || text.contains("```")
        || text.contains("~~~")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    pub anchor: String,
    pub text: String,
    pub source_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocLink {
    pub label: String,
    pub dest: String,
    pub source_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocImage {
    pub alt: String,
    pub dest: String,
    pub source_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkbox {
    pub source_line: usize,
    /// Character column of the marker character (` ` / `x` / `X`) inside `[ ]`.
    pub col_char: usize,
    pub checked: bool,
    pub text: String,
}

/// Convert heading text into a lowercase anchor slug (preserving Unicode letters/digits).
pub fn slugify(text: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in text.trim().chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            out.push(ch);
            dash = false;
        } else if (ch.is_whitespace() || ch == '-' || ch == '_') && !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn line_of(starts: &[usize], offset: usize) -> usize {
    starts.partition_point(|&start| start <= offset)
}

/// Extract Markdown headings with 1-based source line numbers and deduplicated anchors.
pub fn headings(text: &str) -> Vec<Heading> {
    let starts = line_starts(text);
    let mut out = Vec::new();
    let mut seen = std::collections::HashMap::<String, usize>::new();
    let mut current: Option<(u8, usize, String)> = None;
    for (event, range) in Parser::new_ext(text, Options::all()).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                current = Some((level as u8, line_of(&starts, range.start), String::new()));
            }
            Event::Text(s) | Event::Code(s) => {
                if let Some((_, _, buf)) = &mut current {
                    buf.push_str(&s);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, _, buf)) = &mut current {
                    buf.push(' ');
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, source_line, raw)) = current.take() {
                    let text = raw.trim().to_owned();
                    let base = slugify(&text);
                    let count = seen.entry(base.clone()).or_insert(0);
                    let anchor = if *count == 0 {
                        base
                    } else {
                        format!("{base}-{count}")
                    };
                    *count += 1;
                    out.push(Heading {
                        level,
                        anchor,
                        text,
                        source_line,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// Extract Markdown task-list checkboxes (`- [ ]` / `- [x]`) skipping fenced code blocks.
pub fn checkboxes(text: &str) -> Vec<Checkbox> {
    let starts = line_starts(text);
    let mut out = Vec::new();
    let mut current: Option<(usize, usize, bool, String)> = None;
    for (event, range) in Parser::new_ext(text, Options::all()).into_offset_iter() {
        match event {
            Event::TaskListMarker(checked) => {
                if let Some((source_line, col_char, prev_checked, buf)) = current.take() {
                    out.push(Checkbox {
                        source_line,
                        col_char,
                        checked: prev_checked,
                        text: buf.trim().to_owned(),
                    });
                }
                if text.as_bytes().get(range.start) == Some(&b'[') {
                    let source_line = line_of(&starts, range.start);
                    let line_start = starts[source_line - 1];
                    let mark_byte = (range.start + 1).min(text.len());
                    let col_char = text[line_start..mark_byte].chars().count();
                    current = Some((source_line, col_char, checked, String::new()));
                }
            }
            Event::Text(s) | Event::Code(s) => {
                if let Some((_, _, _, buf)) = &mut current {
                    buf.push_str(&s);
                }
            }
            Event::SoftBreak | Event::HardBreak | Event::End(TagEnd::Item) => {
                if let Some((source_line, col_char, checked, buf)) = current.take() {
                    out.push(Checkbox {
                        source_line,
                        col_char,
                        checked,
                        text: buf.trim().to_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    if let Some((source_line, col_char, checked, buf)) = current.take() {
        out.push(Checkbox {
            source_line,
            col_char,
            checked,
            text: buf.trim().to_owned(),
        });
    }
    out
}

/// Extract Markdown links (`[label](dest)`) with 1-based source line numbers.
pub fn links(text: &str) -> Vec<DocLink> {
    let starts = line_starts(text);
    let mut out = Vec::new();
    let mut current: Option<(String, usize, String)> = None;
    for (event, range) in Parser::new_ext(text, Options::all()).into_offset_iter() {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                current = Some((
                    dest_url.into_string(),
                    line_of(&starts, range.start),
                    String::new(),
                ));
            }
            Event::Text(s) | Event::Code(s) => {
                if let Some((_, _, buf)) = &mut current {
                    buf.push_str(&s);
                }
            }
            Event::End(TagEnd::Link) => {
                if let Some((dest, source_line, label)) = current.take() {
                    let label = if label.trim().is_empty() {
                        dest.clone()
                    } else {
                        label.trim().to_owned()
                    };
                    out.push(DocLink {
                        label,
                        dest,
                        source_line,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// Extract Markdown images (`![alt](dest)`) and replace them with private marker tokens
/// so file previews can render relative workspace images inline without touching chat rendering.
pub fn extract_doc_images(text: &str) -> (String, Vec<DocImage>) {
    let starts = line_starts(text);
    let mut images = Vec::new();
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut current: Option<(String, usize, std::ops::Range<usize>, String)> = None;
    for (event, range) in Parser::new_ext(text, Options::all()).into_offset_iter() {
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => {
                current = Some((
                    dest_url.into_string(),
                    line_of(&starts, range.start),
                    range,
                    String::new(),
                ));
            }
            Event::Text(s) | Event::Code(s) => {
                if let Some((_, _, _, alt)) = &mut current {
                    alt.push_str(&s);
                }
            }
            Event::End(TagEnd::Image) => {
                if let Some((dest, source_line, span, alt)) = current.take() {
                    let idx = images.len();
                    images.push(DocImage {
                        alt: alt.trim().to_owned(),
                        dest,
                        source_line,
                    });
                    edits.push((span, format!("\n\n\u{e000}docimg-{idx}\n\n")));
                }
            }
            _ => {}
        }
    }
    if edits.is_empty() {
        return (text.to_owned(), images);
    }
    let mut out = String::with_capacity(text.len() + edits.len() * 16);
    let mut cursor = 0;
    for (range, replacement) in edits {
        if range.start >= cursor && range.end <= text.len() {
            out.push_str(&text[cursor..range.start]);
            out.push_str(&replacement);
            cursor = range.end;
        }
    }
    out.push_str(&text[cursor..]);
    (out, images)
}

pub fn diagrams(text: &str) -> Vec<Diagram> {
    if may_have_diagram(text) {
        typeset(text).1
    } else {
        Vec::new()
    }
}

/// Display math fallback rendered on the terminal's own background (never `code_bg`).
/// Falls back to single-line math when multi-line layout exceeds `room` so fraction
/// bars do not break across wrapped rows.
fn math_lines(source: &str, width: u16) -> Vec<Line<'static>> {
    let room = usize::from(width.saturating_sub(2));
    let multi = math(source, false);
    let chosen = if multi.lines().all(|line| line.width() <= room) {
        multi
    } else {
        math(source, true)
    };
    chosen
        .lines()
        .map(|row| Line::from(vec![Span::raw("  "), Span::raw(row.trim_end().to_owned())]))
        .collect()
}

impl Diagram {
    pub fn title(&self) -> String {
        if self.kind != "mermaid" {
            return "Vega-Lite".into();
        }
        let mut title = "Mermaid".to_owned();
        if let Some(kind) = super::diagram::detect_mermaid(&self.source) {
            title.push_str(&format!(" · {kind:?}"));
        }
        if let Some(label) = self.source.lines().find_map(|line| {
            let line = line.trim();
            line.strip_prefix("title:")
                .or_else(|| line.strip_prefix("title "))
        }) {
            title.push_str(" · ");
            title.push_str(&super::view::elide_middle(label.trim(), 24));
        }
        title
    }

    pub fn source_lines(&self) -> Vec<Line<'static>> {
        self.source
            .lines()
            .map(|line| Line::raw(line.to_owned()))
            .collect()
    }

    pub fn lines(&self, room: usize) -> Result<Arc<[Line<'static>]>, String> {
        let mermaid = self.kind == "mermaid";
        let key = if mermaid { Kind::Mermaid } else { Kind::Chart };
        let Some(Rendered::Lines(lines)) = remembered((key, self.source.clone(), room), || {
            let result = if let Some(lines) = chart::render(
                &self.kind,
                &self.source,
                room.max(usize::from(chart::MIN_WIDTH)),
            ) {
                Ok(Arc::from(lines))
            } else if mermaid {
                diagram_lines(&self.source, room).map(Arc::from)
            } else {
                Err("不支持的 Vega-Lite 图表或语法错误".into())
            };
            Some(Rendered::Lines(result))
        }) else {
            unreachable!()
        };
        lines
    }

    fn inline(&self, width: u16, height: Option<u16>) -> Vec<Line<'static>> {
        let room = usize::from(width.saturating_sub(2));
        let note = match self.lines(room) {
            Ok(lines)
                if height.is_none_or(|h| lines.len() <= usize::from(h / 2))
                    && lines.iter().all(|line| line.width() <= room) =>
            {
                return lines.to_vec();
            }
            // Other popups and board previews cannot open a nested diagram pager.
            _ if height.is_none() => return self.source_lines(),
            Ok(_) => "展开 / Tab 源码",
            Err(_) => "查看源码 · 解析失败",
        };
        vec![Line::styled(
            format!("{} · Ctrl+X m {note}", self.title()),
            theme::accent(),
        )]
    }

    pub fn save(&self, dir: &std::path::Path) -> crate::Result<String> {
        use sha2::{Digest, Sha256};
        use std::io::Write;
        let ext = if self.kind == "mermaid" {
            "mmd"
        } else {
            "json"
        };
        let hash = format!("{:x}", Sha256::digest(self.source.as_bytes()));
        let path = dir.join(format!("praxis-{}.{ext}", &hash[..12]));
        std::fs::File::create_new(&path)?.write_all(self.source.as_bytes())?;
        Ok(format!("已保存 {}", path.display()))
    }
}

fn fenced<'a>(rows: impl Iterator<Item = &'a str>, margin: &str) -> String {
    let body = rows.map(str::trim_end).collect::<Vec<_>>().join("\n");
    format!("{margin}```\n{body}\n```\n{margin}")
}

#[derive(Clone)]
struct MarkdownStyle;

impl tui_markdown::StyleSheet for MarkdownStyle {
    fn code(&self) -> Style {
        theme::fg(theme::palette().violet)
    }
}

/// Render markdown as styled lines: headings, quotes and code blocks are
/// shown by their style, without the `#`, `>` and fence characters.
pub fn render(text: &str, width: u16, height: Option<u16>) -> Vec<Line<'static>> {
    render_rich(text, width, height, None).0
}

/// Render markdown, substituting cached inline images for top-level display
/// math and diagrams when `pics` supports a real graphics protocol. Missing
/// entries fall back to themed text/Unicode and return queued [`RichRequest`]s.
pub(super) type InlineWanted = (usize, usize, RichRequest);

pub(super) fn render_rich(
    text: &str,
    width: u16,
    height: Option<u16>,
    pics: Option<&Pictures>,
) -> (Vec<Line<'static>>, Vec<InlineRich>, Vec<InlineWanted>) {
    let options = tui_markdown::Options::new(MarkdownStyle)
        .table_width(width.max(1))
        .code_theme(theme::code_theme());
    let (text, charts, math_blocks) = typeset(text);
    let rich_pics = pics.filter(|p| p.supports_rich_images() && height.is_some());
    let dark = !theme::is_light();
    let fg = theme::body_fg_rgb();
    let image_cols = width.saturating_sub(3);
    let mut in_code = false;
    let mut lines = Vec::new();
    let mut slots = Vec::new();
    let mut requests = Vec::new();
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
            && let Some(source) = content
                .strip_prefix(MATH)
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| math_blocks.get(n))
        {
            let mut pending = None;
            if let Some(pics) = rich_pics {
                let dpi = latex_image::quantized_dpi(pics.font_height());
                let key = latex_image::render_key(source, dark, fg, dpi);
                if let Some(img_ref) = pics.rich_image(&key) {
                    let (_, n) = pics.inline_rich(&img_ref, image_cols);
                    if n > 0 {
                        slots.push(InlineRich {
                            line: lines.len(),
                            image: img_ref,
                        });
                        lines.extend((0..n).map(|_| Line::raw("")));
                        continue;
                    }
                } else {
                    pending = Some(RichRequest {
                        key,
                        kind: "latex".into(),
                        source: source.clone(),
                        dark,
                        fg,
                        dpi,
                    });
                }
            }
            let fallback = math_lines(source, width);
            if let Some(req) = pending {
                requests.push((lines.len(), fallback.len(), req));
            }
            lines.extend(fallback);
            continue;
        }
        if in_code
            && let Some(drawn) = content
                .strip_prefix(CHART)
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| charts.get(n))
        {
            let mut pending = None;
            if let Some(pics) = rich_pics {
                let key = vector_diagram::render_key(&drawn.kind, &drawn.source, dark);
                if let Some(img_ref) = pics.rich_image(&key) {
                    let (_, n) = pics.inline_rich(&img_ref, image_cols);
                    if n > 0 {
                        slots.push(InlineRich {
                            line: lines.len(),
                            image: img_ref,
                        });
                        lines.extend((0..n).map(|_| Line::raw("")));
                        continue;
                    }
                } else {
                    pending = Some(RichRequest {
                        key,
                        kind: drawn.kind.clone(),
                        source: drawn.source.clone(),
                        dark,
                        fg: (0, 0, 0),
                        dpi: 0,
                    });
                }
            }
            let start_line = lines.len();
            let fallback = drawn.inline(width, height);
            let count = fallback.len();
            if let Some(req) = pending {
                requests.push((start_line, count, req));
            }
            for row in fallback {
                let mut spans = row.spans;
                spans.insert(0, Span::raw("  "));
                lines.push(Line::from(spans).style(row.style));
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
    (lines, slots, requests)
}

#[cfg(test)]
mod tests {
    use super::render;

    fn text(markdown: &str, width: u16) -> String {
        render(markdown, width, Some(60))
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
    fn a_katex_delimiter_never_reaches_into_code() {
        let source = "open \\( here\n\n```\nlet re = r\"a\\)b\";\n```\n";
        assert_eq!(super::dollars(source), source);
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
    fn flowcharts_are_compact_and_use_the_terminal_background() {
        let input = "入口 `cli.ts`\n\n```mermaid\nflowchart TD\nA[飞书私聊消息] --> B[校验发送者]\nB -->|通过| C[下载图片资源]\nB -->|不通过| D[丢弃并记日志]\n```";
        let rows = render(input, 180, Some(60));
        let code = rows
            .iter()
            .flat_map(|l| &l.spans)
            .find(|s| s.content == "cli.ts")
            .unwrap();
        assert_eq!(code.style.fg, Some(super::theme::palette().violet));
        assert!(
            rows.iter()
                .all(|l| l.style.bg.is_none() && l.spans.iter().all(|s| s.style.bg.is_none()))
        );
        let output = text(input, 180);
        assert!(
            output.contains("下载图片资源") && output.contains("┌"),
            "{output}"
        );
        assert!(rows.len() <= 19, "{output}");
    }

    #[test]
    fn a_wide_diagram_keeps_its_source_when_saved() {
        let source = "flowchart LR\n  A[长标签不换行] --> B[最右边的节点]\n";
        let input = format!("```mermaid\n{source}```");
        assert!(text(&input, 32).contains("展开"));
        let diagram = super::diagrams(&input).pop().unwrap();
        let dir = tempfile::tempdir().unwrap();
        diagram.save(dir.path()).unwrap();
        let file = dir
            .path()
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(file.extension().unwrap(), "mmd");
        assert_eq!(std::fs::read_to_string(file).unwrap(), source);
        assert!(diagram.save(dir.path()).is_err());
    }

    #[test]
    fn math_and_mermaid_become_unicode_text() {
        assert_eq!(
            super::formula_source("⋅ $x^2$ and $x^2$", "x²").as_deref(),
            Some("$x^2$")
        );
        assert_eq!(
            super::formula_source("```math\nx^2\n```", "x²").as_deref(),
            Some("x^2")
        );
        assert_eq!(
            super::formula_source(r"Area $x^2$", "x²").as_deref(),
            Some("$x^2$")
        );
        let markdown = "Inline: $x^2 + \\alpha_1 * 2$ and $\\mathbb{R}$, `$x^2$`.\n\n$$\n\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}\n$$\n\n```mermaid\ngraph LR\n  A[Start] --> B[End]\n```\n";
        insta::assert_snapshot!("math_and_mermaid", text(markdown, 60));
        let notations = r#"Inline \(x_i \in \mathbb{R}\), $\text{if } x > 0$, $\frac{a+b}{2}$ and `\(code\)`.

\[
\mathrm{softmax}\left(\frac{QK^T}{\sqrt{d_k}}\right)
\]

```katex
\int_0^1 x^2\,dx = \frac{1}{3}
```

- in a list: $$\lim_{n\to\infty} a_n = 0$$
"#;
        insta::assert_snapshot!("math_notations", text(notations, 60));
        assert!(
            render(markdown, 12, None)
                .iter()
                .any(|line| line.to_string().contains("graph LR"))
        );
        let narrow = text(markdown, 12);
        assert!(narrow.contains("展开") && !narrow.contains("A[Start]"));
    }

    #[test]
    fn mermaid_text_layout_keeps_flow_and_sequence_content_on_narrow_width() {
        let flow = super::diagram_lines(
            "flowchart LR\n  A[输入] --> B{检查}\n  B -->|是| C[输出]\n  B -->|否| D[重试]",
            40,
        )
        .unwrap();
        let flow_text = flow
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(flow_text.contains("输入") && flow_text.contains("检查"));
        assert!(flow_text.contains("节点"));

        let sequence = super::diagram_lines(
            "sequenceDiagram\n  participant U as 用户\n  participant P as Praxis\n  U->>P: 发送\n  P-->>U: 回复",
            40,
        )
        .unwrap();
        let sequence_text = sequence
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(sequence_text.contains("用户") && sequence_text.contains("发送"));
        assert!(sequence_text.contains("参与者"));
        assert!(sequence_text.contains("──▶"));
        let wide = super::diagram_lines(
            "sequenceDiagram\n  participant U as 用户\n  participant P as Praxis\n  U->>P: 这是一条很长的消息，需要在终端中折行",
            100,
        )
        .unwrap()
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
        assert!(wide.contains("用户") && wide.contains("Praxis") && wide.contains("消息"));
    }

    #[test]
    fn sequence_diagram_keeps_structure_lines_in_source_order() {
        let lines = super::diagram_lines(
            "sequenceDiagram\n  participant A\n  participant B\n  A->>B: 第一步\n  loop 重试\n    A->>B: 第二步\n  end\n  A->>B: 第三步",
            100,
        )
        .unwrap()
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>();
        let pos = |needle: &str| {
            lines
                .iter()
                .position(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle:?} in {lines:?}"))
        };
        let first = pos("第一步");
        let loop_start = pos("loop 重试");
        let second = pos("第二步");
        let loop_end = pos("end");
        let third = pos("第三步");
        assert!(first < loop_start, "{lines:?}");
        assert!(loop_start < second && second < loop_end, "{lines:?}");
        assert!(loop_end < third, "{lines:?}");
    }

    #[test]
    fn flat_math_uses_unicode_for_common_relations_and_operators() {
        assert_eq!(
            super::flat(r"a\le b \to \infty, \sum_{i=1}^{n} i \neq 0"),
            "a≤ b → ∞, ∑_{i=1}^{n} i ≠ 0"
        );
        assert_eq!(
            super::flat(r"\partial_x f \in A \cap B \Rightarrow f \approx 1"),
            "∂_x f ∈ A ∩ B ⇒ f ≈ 1"
        );
        assert_eq!(
            super::flat(r"\vec{v} \perp \vec{w}, \theta=90\degree \therefore v\propto w"),
            "⃗v ⊥ ⃗w, θ=90° ∴ v∝ w"
        );
    }

    #[test]
    fn screenshot_formulas_and_rich_fallback_stay_clean() {
        let doc = concat!(
            "Euler: $e^{i\\pi}+1=0$ and `$x^2$`.\n\n",
            "$$\n\\lim_{n\\to\\infty}\\left(1+\\frac1n\\right)^n = e\n$$\n\n",
            "$$\n\\int_{-\\infty}^{\\infty} e^{-x^2}\\,dx = \\sqrt{\\pi}\n$$\n\n",
            "$$\n\\sum_{k=1}^{n} \\frac{1}{k^2} = \\frac{\\pi^2}{6}\n$$\n\n",
            "$$\n\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}\n$$\n\n",
            "$$\n\\begin{aligned} f(x) &= x^2 + 1 \\\\ f'(x) &= 2x \\end{aligned}\n$$\n\n",
            "$$\n\\text{均方误差} = \\frac{1}{n}\\sum_{i=1}^{n} (y_i - \\hat{y}_i)^2\n$$\n\n",
            "```rust\nlet s = \"$$x^2$$\";\n```\n\n",
            "- 列表：$$\\lim_{n\\to\\infty}\\left(1+\\frac1n\\right)^n$$\n",
            "> 引用：$e^{i\\pi}+1=0$\n\n",
            "```mermaid\nflowchart TD\nA[开始请求] --> B{校验通过?}\nB -->|是| C[执行任务]\n```\n\n",
            "```mermaid\nsequenceDiagram\n用户->>守护: 提交作业\n守护-->>用户: 返回状态\n```\n\n",
            "```mermaid\nstateDiagram-v2\n[*] --> 运行中\n运行中 --> 已完成\n```\n",
        );
        let rows = render(doc, 80, Some(40));
        // Only the fenced rust snippet should carry code_bg().
        let bg_rows: Vec<String> = rows
            .iter()
            .filter(|l| l.style.bg == Some(super::theme::code_bg()))
            .map(|l| l.to_string())
            .collect();
        assert_eq!(bg_rows.len(), 1, "{bg_rows:?}");
        assert!(bg_rows[0].contains("$$x^2$$"), "{bg_rows:?}");

        // Narrow width downgrades display fractions to a single line (no wrapped bar).
        let narrow_src = "$$\n\\sum_{k=1}^{n} \\frac{1}{k^2} = \\frac{\\pi^2}{6}\n$$";
        let narrow = text(narrow_src, 10);
        assert!(!narrow.contains('─'), "{narrow}");
        assert_eq!(
            super::formula_source(narrow_src, narrow.trim()).as_deref(),
            Some(narrow_src)
        );
        let inline_lim = text(r"$\lim_{n\to\infty}\left(1+\frac1n\right)^n$", 60);
        assert!(
            !inline_lim.contains("\\frac") && !inline_lim.contains("\\left"),
            "{inline_lim}"
        );

        // Off/Halfblocks never queue rich jobs.
        let mut pics = super::Pictures::new();
        assert!(
            super::render_rich(doc, 80, Some(40), Some(&pics))
                .2
                .is_empty()
        );
        pics.set(crate::config::ImageMode::Off);
        assert!(
            super::render_rich(doc, 80, Some(40), Some(&pics))
                .2
                .is_empty()
        );

        // Kitty queues display math + diagrams, then replaces cached entries with slots.
        pics.set(crate::config::ImageMode::Kitty);
        let (_, slots_before, wanted) = super::render_rich(doc, 80, Some(40), Some(&pics));
        assert!(slots_before.is_empty());
        assert!(
            wanted.iter().filter(|(_, _, r)| r.kind == "latex").count() == 6,
            "expected 6 top-level display math blocks"
        );
        assert!(
            wanted
                .iter()
                .filter(|(_, _, r)| r.kind == "mermaid")
                .count()
                == 3,
            "expected 3 top-level mermaid blocks"
        );
        let first_req = wanted[0].2.clone();
        pics.queue_rich(first_req.clone());
        let img = image::DynamicImage::new_rgba8(200, 60);
        let img_ref = crate::images::ImageRef {
            sha256: first_req.key.clone(),
            mime: "image/png".into(),
            width: 200,
            height: 60,
            name: None,
        };
        pics.insert_rich(first_req.key.clone(), Some((img_ref, img)));
        let (lines_after, slots_after, _) = super::render_rich(doc, 80, Some(40), Some(&pics));
        assert_eq!(slots_after.len(), 1);
        assert_eq!(
            pics.rich_source(&slots_after[0].image.sha256).as_deref(),
            Some(first_req.source.as_str())
        );
        assert!(lines_after[slots_after[0].line].to_string().is_empty());
    }
}
