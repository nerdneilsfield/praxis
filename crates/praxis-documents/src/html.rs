//! Offline HTML documents. Only elements emitted here are trusted markup.
use super::{Result, Value, text};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd, html::push_html};
use std::fmt::Write;
const LAYOUTS: &[&str] = &[
    "doc",
    "sheet",
    "magazine",
    "brief",
    "compare",
    "timeline",
    "deck",
    "gallery",
    "notebook",
    "dashboard",
];
const THEMES: &[&str] = &[
    "auto",
    "paper",
    "blueprint",
    "shadcn",
    "sakura",
    "forest",
    "ink",
    "amber",
    "ocean",
    "plum",
    "newsprint",
    "night",
];
pub fn help(component: Option<&str>) -> Result<String> {
    let examples = [
        ("flow", "选题 -> 取证 -> 复核 -> 交付"),
        ("metrics", "样本 | 128\n通过率 | 95%"),
        ("bars", "基线 | 32\n改进 | 46"),
        ("timeline", "周一 | 取证\n周五 | 复核"),
        ("cards", "方案 A | 适合离线工作\n方案 B | 多人协作"),
        ("callout", "关键结论 | 成本下降 15%"),
        ("compare", "A | 成本低\nB | 延迟低"),
        ("steps", "第一步 | 打开文件\n第二步 | 核实页码"),
        ("details", "证据 | 见第 3 页"),
    ];
    let mut result = format!(
        "Layouts: {}\nThemes: {}\nUse Markdown with ## sections. Optional front matter: ---\ntitle: Example\n---\n",
        LAYOUTS.join(", "),
        THEMES.join(", ")
    );
    if let Some(name) = component
        && !matches!(name, "format" | "themes" | "templates")
        && !examples.iter().any(|e| e.0 == name)
    {
        return Err(format!("unknown component {name}").into());
    }
    for (name, body) in examples {
        if component.is_none() || matches!(component, Some("format")) || component == Some(name) {
            writeln!(result, "```{name}\n{body}\n```")?;
        }
    }
    Ok(result)
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn component(name: &str, raw: &str) -> Result<Option<String>> {
    if name == "flow" {
        let arrows = r#"<svg width="24" height="14" viewBox="0 0 24 14" aria-hidden="true"><path d="M1 7h21m-6-6 6 6-6 6" stroke="currentColor" fill="none" stroke-width="2"/></svg>"#;
        let items = raw
            .trim()
            .replace('→', "->")
            .split("->")
            .map(|s| format!("<b>{}</b>", escape(s.trim())))
            .collect::<Vec<_>>()
            .join(arrows);
        return Ok(Some(format!("<div class=flow>{items}</div>")));
    }
    if !matches!(
        name,
        "bars" | "metrics" | "cards" | "timeline" | "compare" | "steps" | "details" | "callout"
    ) {
        return Ok(None);
    }
    let pairs: Vec<_> = raw
        .lines()
        .filter(|s| !s.trim().is_empty())
        .map(|line| line.split_once('|').unwrap_or((line, "")))
        .map(|(a, b)| (escape(a.trim()), escape(b.trim())))
        .collect();
    let mut out = format!("<div class=\"blocks {name}\">");
    let mut max = 0.0_f64;
    if name == "bars" {
        for (_, v) in &pairs {
            let n = v.parse::<f64>()?;
            if !n.is_finite() || n < 0. {
                return Err("bars require non-negative numbers".into());
            }
            max = max.max(n);
        }
    }
    for (k, v) in pairs {
        match name {
            "details" => write!(out, "<details><summary>{k}</summary>{v}</details>")?,
            "bars" => write!(
                out,
                "<label>{k}<meter min=0 max=\"{}\" value=\"{v}\"></meter><b>{v}</b></label>",
                max.max(f64::EPSILON)
            )?,
            _ => write!(out, "<article><b>{k}</b><span>{v}</span></article>")?,
        }
    }
    out.push_str("</div>");
    Ok(Some(out))
}
fn markdown(source: &str, rich: bool) -> Result<String> {
    let mut events = Parser::new_ext(
        source,
        Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_FOOTNOTES,
    )
    .peekable();
    let mut html = vec![];
    let mut sections = 0;
    while let Some(event) = events.next() {
        match event {
            Event::Html(s) | Event::InlineHtml(s) => html.push(Event::Text(s)),
            Event::Start(Tag::Heading {
                level: pulldown_cmark::HeadingLevel::H2,
                ..
            }) if rich => {
                if sections > 0 {
                    html.push(Event::Html("</section>".into()))
                }
                sections += 1;
                html.push(Event::Html(
                    format!("<section id=\"panel-{sections}\">").into(),
                ));
                html.push(event);
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref label))) if rich => {
                let mut body = String::new();
                for next in events.by_ref() {
                    match next {
                        Event::Text(t) => body.push_str(&t),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => (),
                    }
                }
                if let Some(s) = component(label.trim(), &body)? {
                    html.push(Event::Html(s.into()))
                } else {
                    html.extend([
                        event,
                        Event::Text(body.into()),
                        Event::End(TagEnd::CodeBlock),
                    ])
                }
            }
            other => html.push(other),
        }
    }
    if sections > 0 {
        html.push(Event::Html("</section>".into()))
    }
    let mut output = String::new();
    push_html(&mut output, html.into_iter());
    Ok(output)
}
pub fn render(v: &Value) -> Result<Vec<u8>> {
    let rich = v["op"] == "answer_html";
    let layout = v["template"].as_str().unwrap_or("doc");
    let theme = v["theme"].as_str().unwrap_or("auto");
    if !LAYOUTS.contains(&layout) || !THEMES.contains(&theme) {
        return Err("unknown layout or theme, see html_help()".into());
    }
    let source = text(v, if rich { "draft" } else { "markdown" })?.replace("\r\n", "\n");
    let (front, body) = if rich {
        source
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .unwrap_or(("", &source))
    } else {
        ("", source.as_str())
    };
    let title = escape(
        front
            .lines()
            .find_map(|s| s.strip_prefix("title:"))
            .map(|s| s.trim().trim_matches(['\'', '"']))
            .or(v["title"].as_str())
            .unwrap_or("Praxis"),
    );
    let heading = if rich && !body.trim_start().starts_with("# ") {
        format!("<h1>{title}</h1>")
    } else {
        String::new()
    };
    let body = markdown(body, rich)?;
    let css = include_str!("page.css");
    Ok(format!(r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'"><title>{title}</title><style>{css}</style></head><body class="{theme}"><main class="{layout}">{heading}{body}</main></body></html>"#).into_bytes())
}
