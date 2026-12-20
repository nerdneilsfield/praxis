//! Shared HTTP request profile, text decoding, page fetching, and local scraping for web tools.

use crate::config::Web;
use serde::{Deserialize, Serialize};

/// Browser-compatible `Accept` header for HTML and document fetches.
pub const PAGE_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,application/json;q=0.8,text/plain;q=0.7,*/*;q=0.5";

/// `Accept` header for JSON/text search backend APIs.
pub const API_ACCEPT: &str = "application/json,text/plain;q=0.8,*/*;q=0.5";

/// Default `Accept-Language` header shared across host web requests.
pub const ACCEPT_LANGUAGE: &str = "en-US,en;q=0.9,zh-CN;q=0.8,zh;q=0.7";

fn default_true() -> bool {
    true
}

/// One extracted, absolutized, deduplicated hyperlink from a scraped HTML page.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WebLink {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Options for `web.scrape`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WebScrapeOptions {
    #[serde(default)]
    pub formats: Vec<String>,
    #[serde(default = "default_true")]
    pub only_main_content: bool,
    #[serde(default)]
    pub include_tags: Vec<String>,
    #[serde(default)]
    pub exclude_tags: Vec<String>,
    #[serde(default)]
    pub max_length: Option<usize>,
    #[serde(default)]
    pub backend: Option<String>,
}

/// Unified result returned by `web.scrape`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WebScrapeResult {
    pub ok: bool,
    pub backend: String,
    pub url: String,
    pub final_url: String,
    pub status: u16,
    pub content_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WebLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_id: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn default_map_limit() -> usize {
    100
}

/// Options for `web.map`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WebMapOptions {
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default = "default_map_limit")]
    pub limit: usize,
    #[serde(default)]
    pub include_paths: Vec<String>,
    #[serde(default)]
    pub exclude_paths: Vec<String>,
    #[serde(default)]
    pub backend: Option<String>,
}

/// One discovered, normalized, same-origin URL entry from `web.map`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WebMapEntry {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub source: String,
}

/// Unified result returned by `web.map`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WebMapResult {
    pub ok: bool,
    pub backend: String,
    pub url: String,
    pub final_url: String,
    pub status: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WebMapEntry>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Default Praxis User-Agent containing a browser-compatible prefix and product version.
pub fn default_user_agent() -> &'static str {
    concat!(
        "Mozilla/5.0 (compatible; Praxis/",
        env!("CARGO_PKG_VERSION"),
        ")"
    )
}

/// Returns the trimmed non-empty `[web].user_agent` override, or [`default_user_agent`].
pub fn effective_user_agent(web: &Web) -> &str {
    web.user_agent
        .as_deref()
        .map(str::trim)
        .filter(|ua| !ua.is_empty())
        .unwrap_or(default_user_agent())
}

/// Collapses whitespace/newlines into single spaces and truncates safely on char boundaries.
pub fn error_excerpt(body: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut pending_space = false;
    let mut count = 0usize;
    let mut truncated = false;
    for ch in body.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            if count >= max_chars {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        out.push_str("...");
    }
    out
}

#[cfg(feature = "local")]
mod local {
    use super::{
        ACCEPT_LANGUAGE, PAGE_ACCEPT, WebLink, WebMapEntry, WebMapOptions, WebMapResult,
        WebScrapeOptions, WebScrapeResult, effective_user_agent, error_excerpt,
    };
    use crate::{Result, cancel::Cancellation, config::Web};
    use std::collections::HashMap;

    const SKIP_RAW_TAGS: &[&str] = &["script", "style", "noscript", "template"];
    const MAIN_SKIP_TAGS: &[&str] = &["nav", "footer", "aside", "header", "svg", "form"];
    const BLOCK_BREAK_TAGS: &[&str] = &[
        "br", "p", "div", "li", "h1", "h2", "h3", "h4", "h5", "h6", "tr", "td", "th",
    ];
    const VOID_TAGS: &[&str] = &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ];
    const NOISE_ROLES: &[&str] = &["navigation", "banner", "contentinfo"];
    const NOISE_TOKENS: &[&str] = &["cookie-banner", "advertisement", "ad-banner", "sidebar"];
    const PROTECTED_TAGS: &[&str] = &["html", "body", "main", "article"];

    impl WebScrapeResult {
        fn failed(url: impl Into<String>, error: impl Into<String>) -> Self {
            Self {
                ok: false,
                backend: "local".into(),
                url: url.into(),
                error: Some(error.into()),
                ..Default::default()
            }
        }
    }

    /// Scraped page result paired with optional full body bytes to archive.
    pub(crate) struct ScrapedPage {
        pub result: WebScrapeResult,
        pub archive_ext: Option<&'static str>,
        pub archive_body: Option<String>,
        pub cut: bool,
    }

    impl ScrapedPage {
        fn failed(url: impl Into<String>, error: impl Into<String>) -> Self {
            Self {
                result: WebScrapeResult::failed(url, error),
                archive_ext: None,
                archive_body: None,
                cut: false,
            }
        }
    }

    /// Truncates `text` to at most `max_bytes` on a UTF-8 char boundary.
    pub(crate) fn truncate_utf8(text: &str, max_bytes: usize) -> (&str, bool) {
        if text.len() <= max_bytes {
            return (text, false);
        }
        let mut end = max_bytes;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        (&text[..end], true)
    }

    fn is_html_content_type(content_type: &str) -> bool {
        let essence = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        essence.contains("html") || essence.contains("xhtml")
    }

    fn decode_entities(input: &str) -> String {
        if !input.contains('&') {
            return input.to_owned();
        }
        let mut out = String::with_capacity(input.len());
        let mut rest = input;
        while let Some(amp) = rest.find('&') {
            out.push_str(&rest[..amp]);
            let after = &rest[amp + 1..];
            if let Some(semi) = after.find(';')
                && semi <= 12
                && let Some(decoded) = decode_one_entity(&after[..semi])
            {
                out.push_str(&decoded);
                rest = &after[semi + 1..];
                continue;
            }
            out.push('&');
            rest = after;
        }
        out.push_str(rest);
        out
    }

    fn decode_one_entity(name: &str) -> Option<String> {
        match name {
            "amp" => Some("&".into()),
            "lt" => Some("<".into()),
            "gt" => Some(">".into()),
            "quot" => Some("\"".into()),
            "apos" | "#39" => Some("'".into()),
            "nbsp" => Some(" ".into()),
            _ => {
                let code = if let Some(hex) =
                    name.strip_prefix("#x").or_else(|| name.strip_prefix("#X"))
                {
                    u32::from_str_radix(hex, 16).ok()?
                } else {
                    let dec = name.strip_prefix('#')?;
                    dec.parse::<u32>().ok()?
                };
                char::from_u32(code).map(|c| c.to_string())
            }
        }
    }

    fn collapse_ws(input: &str) -> String {
        let decoded = decode_entities(input);
        decoded.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn non_empty_ws(input: &str) -> Option<String> {
        let s = collapse_ws(input);
        (!s.is_empty()).then_some(s)
    }

    #[derive(Debug)]
    struct Tag {
        name: String,
        closing: bool,
        self_closing: bool,
        attrs: Vec<(String, String)>,
    }

    impl Tag {
        fn attr(&self, key: &str) -> Option<&str> {
            self.attrs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        }
    }

    /// Finds the byte index immediately after the closing `>` of a tag starting at `start` (`<`).
    fn find_tag_end(s: &str, start: usize) -> Option<usize> {
        let bytes = s.as_bytes();
        let mut i = start + 1;
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                return Some(i + 1);
            }
            i += 1;
        }
        None
    }

    fn parse_tag(raw: &str) -> Option<Tag> {
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'!' || bytes[i] == b'?' {
            return None;
        }
        let closing = bytes[i] == b'/';
        if closing {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }
        let name_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':')
        {
            i += 1;
        }
        if i == name_start {
            return None;
        }
        let name = raw[name_start..i].to_ascii_lowercase();
        if closing {
            return Some(Tag {
                name,
                closing: true,
                self_closing: false,
                attrs: Vec::new(),
            });
        }
        let mut attrs = Vec::new();
        let mut self_closing = false;
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b'/' {
                self_closing = true;
                i += 1;
                continue;
            }
            self_closing = false;
            let key_start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'/'
            {
                i += 1;
            }
            if i == key_start {
                i += 1;
                continue;
            }
            let key = raw[key_start..i].to_ascii_lowercase();
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let value = if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let q = bytes[i];
                    i += 1;
                    let val_start = i;
                    while i < bytes.len() && bytes[i] != q {
                        i += 1;
                    }
                    let val = raw[val_start..i].to_owned();
                    if i < bytes.len() {
                        i += 1;
                    }
                    val
                } else {
                    let val_start = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    raw[val_start..i].to_owned()
                }
            } else {
                String::new()
            };
            attrs.push((key, value));
        }
        let self_closing = self_closing || VOID_TAGS.contains(&name.as_str());
        Some(Tag {
            name,
            closing: false,
            self_closing,
            attrs,
        })
    }

    /// Finds the closing tag `</name>` starting from `from`, returning `(close_start, close_end)`.
    /// Does not nest (appropriate for raw-text elements like `script`, `style`, `title`).
    fn find_closing_tag_simple(html: &str, name: &str, from: usize) -> Option<(usize, usize)> {
        let mut i = from;
        while let Some(rel) = html[i..].find('<') {
            let start = i + rel;
            let end = find_tag_end(html, start)?;
            if let Some(tag) = parse_tag(&html[start + 1..end - 1])
                && tag.closing
                && tag.name == name
            {
                return Some((start, end));
            }
            i = end;
        }
        None
    }

    /// Finds the matching closing tag `</name>` respecting nesting of the same tag name.
    /// Returns `(close_start, close_end)` when balanced, or `None` if unclosed.
    fn find_matching_close(html: &str, name: &str, from: usize) -> Option<(usize, usize)> {
        let mut depth = 1usize;
        let mut i = from;
        while let Some(rel) = html[i..].find('<') {
            let start = i + rel;
            if html[start..].starts_with("<!--") {
                i = html[start + 4..]
                    .find("-->")
                    .map_or(html.len(), |p| start + 4 + p + 3);
                continue;
            }
            let Some(end) = find_tag_end(html, start) else {
                break;
            };
            if let Some(tag) = parse_tag(&html[start + 1..end - 1]) {
                if !tag.closing && SKIP_RAW_TAGS.contains(&tag.name.as_str()) && tag.name != name {
                    if let Some((_, skip_end)) = find_closing_tag_simple(html, &tag.name, end) {
                        i = skip_end;
                        continue;
                    }
                    break;
                }
                if tag.name == name {
                    if tag.closing {
                        depth -= 1;
                        if depth == 0 {
                            return Some((start, end));
                        }
                    } else if !tag.self_closing {
                        depth += 1;
                    }
                }
            }
            i = end;
        }
        None
    }

    fn inner_text(html: &str) -> String {
        let mut out = String::new();
        let mut i = 0;
        while let Some(rel) = html[i..].find('<') {
            let start = i + rel;
            out.push_str(&html[i..start]);
            if html[start..].starts_with("<!--") {
                i = html[start + 4..]
                    .find("-->")
                    .map_or(html.len(), |p| start + 4 + p + 3);
                continue;
            }
            let Some(end) = find_tag_end(html, start) else {
                return collapse_ws(&out);
            };
            if let Some(tag) = parse_tag(&html[start + 1..end - 1]) {
                if !tag.closing && SKIP_RAW_TAGS.contains(&tag.name.as_str()) {
                    i = find_closing_tag_simple(html, &tag.name, end)
                        .map_or(html.len(), |(_, skip_end)| skip_end);
                    continue;
                }
                if BLOCK_BREAK_TAGS.contains(&tag.name.as_str()) {
                    out.push(' ');
                }
            }
            i = end;
        }
        out.push_str(&html[i..]);
        collapse_ws(&out)
    }

    struct HtmlMetadata {
        title: Option<String>,
        description: Option<String>,
        canonical: Option<String>,
        language: Option<String>,
    }

    fn resolve_http_url(base: &url::Url, raw: &str) -> Option<String> {
        let decoded = decode_entities(raw);
        let trimmed = decoded.trim();
        if trimmed.is_empty() {
            return None;
        }
        let resolved = base.join(trimmed).ok()?;
        matches!(resolved.scheme(), "http" | "https").then(|| resolved.to_string())
    }

    fn resolve_base_url(html: &str, final_url: &url::Url) -> url::Url {
        let mut i = 0;
        while let Some(rel) = html[i..].find('<') {
            let start = i + rel;
            if html[start..].starts_with("<!--") {
                i = html[start + 4..]
                    .find("-->")
                    .map_or(html.len(), |p| start + 4 + p + 3);
                continue;
            }
            let Some(end) = find_tag_end(html, start) else {
                break;
            };
            if let Some(tag) = parse_tag(&html[start + 1..end - 1]) {
                if !tag.closing && SKIP_RAW_TAGS.contains(&tag.name.as_str()) {
                    i = find_closing_tag_simple(html, &tag.name, end)
                        .map_or(html.len(), |(_, skip_end)| skip_end);
                    continue;
                }
                if !tag.closing
                    && tag.name == "base"
                    && let Some(href) = tag.attr("href")
                    && let Some(resolved) = resolve_http_url(final_url, href)
                    && let Ok(parsed) = url::Url::parse(&resolved)
                {
                    return parsed;
                }
            }
            i = end;
        }
        final_url.clone()
    }

    fn extract_metadata(html: &str, final_url: &url::Url) -> HtmlMetadata {
        let mut title_tag = None;
        let mut og_title = None;
        let mut twitter_title = None;
        let mut desc = None;
        let mut og_desc = None;
        let mut canonical = None;
        let mut language = None;
        let mut i = 0;

        while let Some(rel) = html[i..].find('<') {
            let start = i + rel;
            if html[start..].starts_with("<!--") {
                i = html[start + 4..]
                    .find("-->")
                    .map_or(html.len(), |p| start + 4 + p + 3);
                continue;
            }
            let Some(end) = find_tag_end(html, start) else {
                break;
            };
            if let Some(tag) = parse_tag(&html[start + 1..end - 1])
                && !tag.closing
            {
                if SKIP_RAW_TAGS.contains(&tag.name.as_str()) {
                    i = find_closing_tag_simple(html, &tag.name, end)
                        .map_or(html.len(), |(_, skip_end)| skip_end);
                    continue;
                }
                match tag.name.as_str() {
                    "html" if language.is_none() => {
                        language = tag.attr("lang").and_then(non_empty_ws);
                    }
                    "title" if title_tag.is_none() => {
                        if let Some((close_start, close_end)) =
                            find_closing_tag_simple(html, "title", end)
                        {
                            title_tag = non_empty_ws(&html[end..close_start]);
                            i = close_end;
                            continue;
                        }
                    }
                    "meta" => {
                        let name = tag.attr("name").map(str::to_ascii_lowercase);
                        let prop = tag.attr("property").map(str::to_ascii_lowercase);
                        let content = tag.attr("content").and_then(non_empty_ws);
                        if let Some(content) = content {
                            match (name.as_deref(), prop.as_deref()) {
                                (Some("description"), _) if desc.is_none() => {
                                    desc = Some(content);
                                }
                                (_, Some("og:description")) if og_desc.is_none() => {
                                    og_desc = Some(content);
                                }
                                (_, Some("og:title")) if og_title.is_none() => {
                                    og_title = Some(content);
                                }
                                (Some("twitter:title"), _) if twitter_title.is_none() => {
                                    twitter_title = Some(content);
                                }
                                _ => {}
                            }
                        }
                    }
                    "link" if canonical.is_none() => {
                        let is_canonical = tag.attr("rel").is_some_and(|r| {
                            r.split_whitespace()
                                .any(|t| t.eq_ignore_ascii_case("canonical"))
                        });
                        if is_canonical && let Some(href) = tag.attr("href") {
                            canonical = resolve_http_url(final_url, href);
                        }
                    }
                    _ => {}
                }
            }
            i = end;
        }

        HtmlMetadata {
            title: title_tag.or(og_title).or(twitter_title),
            description: desc.or(og_desc),
            canonical,
            language,
        }
    }

    /// Extracts absolutized, deduplicated `http`/`https` hyperlinks from HTML.
    /// Honors `<base href="...">` when present, otherwise resolves against `base_url`.
    pub(crate) fn extract_links(html: &str, base_url: &url::Url) -> Vec<WebLink> {
        let base = resolve_base_url(html, base_url);
        let mut links: Vec<WebLink> = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut i = 0;

        while let Some(rel) = html[i..].find('<') {
            let start = i + rel;
            if html[start..].starts_with("<!--") {
                i = html[start + 4..]
                    .find("-->")
                    .map_or(html.len(), |p| start + 4 + p + 3);
                continue;
            }
            let Some(end) = find_tag_end(html, start) else {
                break;
            };
            if let Some(tag) = parse_tag(&html[start + 1..end - 1])
                && !tag.closing
            {
                if SKIP_RAW_TAGS.contains(&tag.name.as_str()) {
                    i = find_closing_tag_simple(html, &tag.name, end)
                        .map_or(html.len(), |(_, skip_end)| skip_end);
                    continue;
                }
                if tag.name == "a"
                    && let Some(raw_href) = tag.attr("href")
                {
                    let (text, next_i) = if tag.self_closing {
                        (None, end)
                    } else if let Some((close_start, close_end)) =
                        find_matching_close(html, "a", end)
                    {
                        let t = non_empty_ws(&inner_text(&html[end..close_start]));
                        (t, close_end)
                    } else {
                        (None, end)
                    };
                    if let Some(url) = resolve_http_url(&base, raw_href) {
                        let title = tag.attr("title").and_then(non_empty_ws);
                        if let Some(&idx) = seen.get(&url) {
                            if links[idx].text.is_none() {
                                links[idx].text = text;
                            }
                            if links[idx].title.is_none() {
                                links[idx].title = title;
                            }
                        } else {
                            seen.insert(url.clone(), links.len());
                            links.push(WebLink { url, text, title });
                        }
                    }
                    i = next_i;
                    continue;
                }
            }
            i = end;
        }

        links
    }

    fn extract_blocks(html: &str, target_tags: &[&str]) -> Vec<String> {
        let mut blocks = Vec::new();
        let mut i = 0;
        while let Some(rel) = html[i..].find('<') {
            let start = i + rel;
            if html[start..].starts_with("<!--") {
                i = html[start + 4..]
                    .find("-->")
                    .map_or(html.len(), |p| start + 4 + p + 3);
                continue;
            }
            let Some(end) = find_tag_end(html, start) else {
                break;
            };
            if let Some(tag) = parse_tag(&html[start + 1..end - 1])
                && !tag.closing
            {
                if SKIP_RAW_TAGS.contains(&tag.name.as_str())
                    && !target_tags.contains(&tag.name.as_str())
                {
                    i = find_closing_tag_simple(html, &tag.name, end)
                        .map_or(html.len(), |(_, skip_end)| skip_end);
                    continue;
                }
                if target_tags.contains(&tag.name.as_str()) {
                    if tag.self_closing {
                        blocks.push(html[start..end].to_owned());
                        i = end;
                    } else if let Some((_, close_end)) = find_matching_close(html, &tag.name, end) {
                        blocks.push(html[start..close_end].to_owned());
                        i = close_end;
                    } else {
                        blocks.push(html[start..].to_owned());
                        break;
                    }
                    continue;
                }
            }
            i = end;
        }
        blocks
    }

    fn is_noise_container(tag: &Tag) -> bool {
        if PROTECTED_TAGS.contains(&tag.name.as_str()) {
            return false;
        }
        if let Some(role) = tag.attr("role") {
            let role = role.trim().to_ascii_lowercase();
            if NOISE_ROLES.contains(&role.as_str()) {
                return true;
            }
        }
        for key in ["class", "id"] {
            if let Some(value) = tag.attr(key)
                && value
                    .split_whitespace()
                    .any(|token| NOISE_TOKENS.contains(&token.to_ascii_lowercase().as_str()))
            {
                return true;
            }
        }
        false
    }

    fn strip_noise_containers(html: &str) -> String {
        let mut out = String::with_capacity(html.len());
        let mut i = 0;
        while let Some(rel) = html[i..].find('<') {
            let start = i + rel;
            out.push_str(&html[i..start]);
            if html[start..].starts_with("<!--") {
                let end = html[start + 4..]
                    .find("-->")
                    .map_or(html.len(), |p| start + 4 + p + 3);
                out.push_str(&html[start..end]);
                i = end;
                continue;
            }
            let Some(end) = find_tag_end(html, start) else {
                out.push_str(&html[start..]);
                return out;
            };
            if let Some(tag) = parse_tag(&html[start + 1..end - 1])
                && !tag.closing
                && is_noise_container(&tag)
            {
                if tag.self_closing {
                    i = end;
                } else {
                    i = find_matching_close(html, &tag.name, end)
                        .map_or(html.len(), |(_, close_end)| close_end);
                }
                continue;
            }
            out.push_str(&html[start..end]);
            i = end;
        }
        out.push_str(&html[i..]);
        out
    }

    fn normalize_tags(tags: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for raw in tags {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty()
                && norm.chars().all(|c| c.is_ascii_alphanumeric())
                && !out.contains(&norm)
            {
                out.push(norm);
            }
        }
        out
    }

    fn select_html(html: &str, only_main_content: bool, include_tags: &[String]) -> String {
        if !include_tags.is_empty() {
            let refs: Vec<&str> = include_tags.iter().map(String::as_str).collect();
            let blocks = extract_blocks(html, &refs);
            let joined = blocks.join("\n");
            return if only_main_content {
                strip_noise_containers(&joined)
            } else {
                joined
            };
        }
        let chosen = if only_main_content {
            let main_blocks = extract_blocks(html, &["main"]);
            let main_joined = main_blocks.join("\n");
            if !inner_text(&main_joined).is_empty() {
                main_joined
            } else {
                let article_blocks = extract_blocks(html, &["article"]);
                let article_joined = article_blocks.join("\n");
                if !inner_text(&article_joined).is_empty() {
                    article_joined
                } else {
                    let body_blocks = extract_blocks(html, &["body"]);
                    if body_blocks.is_empty() {
                        html.to_owned()
                    } else {
                        body_blocks.join("\n")
                    }
                }
            }
        } else {
            html.to_owned()
        };
        if only_main_content {
            strip_noise_containers(&chosen)
        } else {
            chosen
        }
    }

    pub(super) struct RequestedFormats {
        markdown: bool,
        html: bool,
        links: bool,
    }

    pub(super) fn parse_formats(
        formats: &[String],
    ) -> std::result::Result<RequestedFormats, String> {
        if formats.is_empty() {
            return Ok(RequestedFormats {
                markdown: true,
                html: false,
                links: false,
            });
        }
        let mut req = RequestedFormats {
            markdown: false,
            html: false,
            links: false,
        };
        for raw in formats {
            match raw.trim().to_ascii_lowercase().as_str() {
                "markdown" => req.markdown = true,
                "html" => req.html = true,
                "links" => req.links = true,
                other => {
                    return Err(format!(
                        "unknown scrape format `{other}` (expected markdown, html, or links)"
                    ));
                }
            }
        }
        Ok(req)
    }

    fn html_to_markdown(
        html: &str,
        only_main_content: bool,
        exclude_tags: &[String],
    ) -> Result<String> {
        let mut skip: Vec<&str> = SKIP_RAW_TAGS.to_vec();
        if only_main_content {
            for tag in MAIN_SKIP_TAGS {
                if !skip.contains(tag) {
                    skip.push(tag);
                }
            }
        }
        for tag in exclude_tags {
            let s = tag.as_str();
            if !skip.contains(&s) {
                skip.push(s);
            }
        }
        Ok(htmd::HtmlToMarkdown::builder()
            .skip_tags(skip)
            .build()
            .convert(html)?)
    }

    /// Transforms an already-fetched page into a `ScrapedPage` (without archiving or budget truncation).
    pub(super) fn scrape_fetched_page(
        page: FetchedPage,
        formats: &RequestedFormats,
        options: &WebScrapeOptions,
    ) -> ScrapedPage {
        if page.status >= 400 {
            let excerpt = error_excerpt(&page.body, 240);
            let error = if excerpt.is_empty() {
                format!("web.scrape backend `local` returned HTTP {}", page.status)
            } else {
                format!(
                    "web.scrape backend `local` returned HTTP {}: {excerpt}",
                    page.status
                )
            };
            return ScrapedPage {
                result: WebScrapeResult {
                    ok: false,
                    backend: "local".into(),
                    url: page.url,
                    final_url: page.final_url,
                    status: page.status,
                    content_type: page.content_type,
                    error: Some(error),
                    ..Default::default()
                },
                archive_ext: None,
                archive_body: None,
                cut: page.cut,
            };
        }

        let is_html = is_html_content_type(&page.content_type);
        let include_tags = normalize_tags(&options.include_tags);
        let exclude_tags = normalize_tags(&options.exclude_tags);

        let (metadata, links, markdown, html, archive_ext, archive_body) = if is_html {
            let base_url = url::Url::parse(&page.final_url).or_else(|_| url::Url::parse(&page.url));
            let metadata = base_url
                .as_ref()
                .ok()
                .map(|base| extract_metadata(&page.body, base));
            let links = if formats.links {
                base_url
                    .as_ref()
                    .ok()
                    .map(|base| extract_links(&page.body, base))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let selected = if formats.markdown || formats.html {
                Some(select_html(
                    &page.body,
                    options.only_main_content,
                    &include_tags,
                ))
            } else {
                None
            };
            let markdown = if formats.markdown {
                let src = selected.as_deref().unwrap_or(&page.body);
                match html_to_markdown(src, options.only_main_content, &exclude_tags) {
                    Ok(md) => Some(md),
                    Err(error) => {
                        return ScrapedPage {
                            result: WebScrapeResult {
                                ok: false,
                                backend: "local".into(),
                                url: page.url,
                                final_url: page.final_url,
                                status: page.status,
                                content_type: page.content_type,
                                error: Some(format!("web.scrape markdown conversion: {error}")),
                                ..Default::default()
                            },
                            archive_ext: None,
                            archive_body: None,
                            cut: page.cut,
                        };
                    }
                }
            } else {
                None
            };
            let html = formats.html.then_some(selected).flatten();
            let (archive_ext, archive_body) = if let Some(md) = &markdown {
                (Some("md"), Some(md.clone()))
            } else if let Some(h) = &html {
                (Some("html"), Some(h.clone()))
            } else {
                (None, None)
            };
            (metadata, links, markdown, html, archive_ext, archive_body)
        } else {
            let markdown = formats.markdown.then_some(page.body);
            let (archive_ext, archive_body) = if let Some(md) = &markdown {
                (Some("txt"), Some(md.clone()))
            } else {
                (None, None)
            };
            (None, Vec::new(), markdown, None, archive_ext, archive_body)
        };

        ScrapedPage {
            result: WebScrapeResult {
                ok: true,
                backend: "local".into(),
                url: page.url,
                final_url: page.final_url,
                status: page.status,
                content_type: page.content_type,
                title: metadata.as_ref().and_then(|m| m.title.clone()),
                description: metadata.as_ref().and_then(|m| m.description.clone()),
                canonical: metadata.as_ref().and_then(|m| m.canonical.clone()),
                language: metadata.as_ref().and_then(|m| m.language.clone()),
                markdown,
                html,
                links,
                output_id: None,
                truncated: page.cut,
                error: None,
            },
            archive_ext,
            archive_body,
            cut: page.cut,
        }
    }

    /// Fetches and locally scrapes one URL into structured metadata, links, markdown, and/or HTML.
    pub(crate) fn scrape_page(
        client: &reqwest::Client,
        runtime: &tokio::runtime::Runtime,
        web: &Web,
        url: &str,
        options: &WebScrapeOptions,
        limit: usize,
        cancellation: &Cancellation,
    ) -> ScrapedPage {
        let backend = options
            .backend
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(str::to_ascii_lowercase);
        if let Some(name) = backend.as_deref()
            && !matches!(name, "auto" | "local")
        {
            return ScrapedPage::failed(
                url,
                format!("web.scrape backend `{name}` is not available yet"),
            );
        }

        let formats = match parse_formats(&options.formats) {
            Ok(f) => f,
            Err(error) => return ScrapedPage::failed(url, error),
        };

        let target = match url::Url::parse(url) {
            Ok(parsed) => parsed,
            Err(error) => return ScrapedPage::failed(url, format!("web.scrape url: {error}")),
        };
        if !matches!(target.scheme(), "http" | "https") {
            return ScrapedPage::failed(
                url,
                format!(
                    "web.scrape accepts http and https urls, not {}",
                    target.scheme()
                ),
            );
        }

        let page = match fetch_page(client, runtime, web, url, limit, cancellation) {
            Ok(page) => page,
            Err(error) => {
                let message = error.to_string().replacen("web.fetch ", "web.scrape ", 1);
                return ScrapedPage::failed(url, message);
            }
        };

        scrape_fetched_page(page, &formats, options)
    }

    impl WebMapResult {
        fn failed(url: impl Into<String>, error: impl Into<String>) -> Self {
            Self {
                ok: false,
                backend: "local".into(),
                url: url.into(),
                error: Some(error.into()),
                ..Default::default()
            }
        }
    }

    pub(super) fn normalize_map_url(raw: &str) -> Option<url::Url> {
        let mut parsed = url::Url::parse(raw).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return None;
        }
        parsed.set_fragment(None);
        let trimmed_path = parsed.path().trim_end_matches('/');
        if trimmed_path.is_empty() {
            parsed.set_path("/");
        } else if trimmed_path.len() != parsed.path().len() {
            let owned = trimmed_path.to_owned();
            parsed.set_path(&owned);
        }
        if parsed.query().is_some() {
            let mut pairs: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            pairs.sort();
            pairs.dedup();
            if pairs.is_empty() {
                parsed.set_query(None);
            } else {
                parsed
                    .query_pairs_mut()
                    .clear()
                    .extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
            }
        }
        Some(parsed)
    }

    fn normalize_path_prefixes(raw: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for item in raw {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            let with_slash = if trimmed.starts_with('/') {
                trimmed.to_owned()
            } else {
                format!("/{trimmed}")
            };
            let norm = with_slash.trim_end_matches('/');
            let norm = if norm.is_empty() { "/" } else { norm };
            if !out.iter().any(|existing: &String| existing == norm) {
                out.push(norm.to_owned());
            }
        }
        out
    }

    fn path_matches_prefix(path: &str, prefix: &str) -> bool {
        if prefix == "/" {
            return path.starts_with('/');
        }
        path == prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    }

    fn matches_search(entry: &WebMapEntry, tokens: &[String]) -> bool {
        if tokens.is_empty() {
            return true;
        }
        let url_l = entry.url.to_lowercase();
        let title_l = entry.title.as_deref().map(str::to_lowercase);
        let desc_l = entry.description.as_deref().map(str::to_lowercase);
        tokens.iter().all(|tok| {
            url_l.contains(tok.as_str())
                || title_l.as_deref().is_some_and(|t| t.contains(tok.as_str()))
                || desc_l.as_deref().is_some_and(|d| d.contains(tok.as_str()))
        })
    }

    /// Maps a scraped page into normalized, deduplicated, filtered same-origin URL entries.
    pub(super) fn map_scraped_page(scraped: ScrapedPage, options: &WebMapOptions) -> WebMapResult {
        if !scraped.result.ok {
            let error = scraped
                .result
                .error
                .map(|msg| msg.replacen("web.scrape ", "web.map ", 1));
            return WebMapResult {
                ok: false,
                backend: "local".into(),
                url: scraped.result.url,
                final_url: scraped.result.final_url,
                status: scraped.result.status,
                links: Vec::new(),
                truncated: scraped.cut || scraped.result.truncated,
                error,
            };
        }

        let Some(base) = normalize_map_url(&scraped.result.final_url)
            .or_else(|| normalize_map_url(&scraped.result.url))
        else {
            return WebMapResult::failed(
                scraped.result.url,
                "web.map could not parse final URL as http/https",
            );
        };
        let origin = base.origin();

        let mut entries: Vec<(String, WebMapEntry)> = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut push_candidate =
            |raw_url: &str, title: Option<String>, description: Option<String>, source: &str| {
                let Some(norm) = normalize_map_url(raw_url) else {
                    return;
                };
                if norm.origin() != origin {
                    return;
                }
                let key = norm.to_string();
                if let Some(&idx) = seen.get(&key) {
                    if entries[idx].1.title.is_none() {
                        entries[idx].1.title = title;
                    }
                    if entries[idx].1.description.is_none() {
                        entries[idx].1.description = description;
                    }
                } else {
                    seen.insert(key.clone(), entries.len());
                    entries.push((
                        norm.path().to_owned(),
                        WebMapEntry {
                            url: key,
                            title,
                            description,
                            source: source.to_owned(),
                        },
                    ));
                }
            };

        push_candidate(
            &scraped.result.final_url,
            scraped.result.title,
            scraped.result.description,
            "page",
        );
        if let Some(canonical) = scraped.result.canonical.as_deref() {
            push_candidate(canonical, None, None, "canonical");
        }
        for link in scraped.result.links {
            let title = link.text.or_else(|| link.title.clone());
            let description = link
                .title
                .filter(|lt| title.as_deref() != Some(lt.as_str()));
            push_candidate(&link.url, title, description, "link");
        }

        let include_paths = normalize_path_prefixes(&options.include_paths);
        let exclude_paths = normalize_path_prefixes(&options.exclude_paths);
        let tokens: Vec<String> = options
            .search
            .as_deref()
            .map(|s| s.split_whitespace().map(str::to_lowercase).collect())
            .unwrap_or_default();

        let mut links: Vec<WebMapEntry> = entries
            .into_iter()
            .filter(|(path, _)| {
                (include_paths.is_empty()
                    || include_paths.iter().any(|p| path_matches_prefix(path, p)))
                    && !exclude_paths.iter().any(|p| path_matches_prefix(path, p))
            })
            .filter(|(_, entry)| matches_search(entry, &tokens))
            .map(|(_, entry)| entry)
            .collect();

        let limit = options.limit.clamp(1, 500);
        let over_limit = links.len() > limit;
        links.truncate(limit);

        WebMapResult {
            ok: true,
            backend: "local".into(),
            url: scraped.result.url,
            final_url: scraped.result.final_url,
            status: scraped.result.status,
            links,
            truncated: over_limit || scraped.cut || scraped.result.truncated,
            error: None,
        }
    }

    /// Discovers normalized same-origin URLs from one page via local `scrape_page`.
    pub(crate) fn map_site(
        client: &reqwest::Client,
        runtime: &tokio::runtime::Runtime,
        web: &Web,
        url: &str,
        options: &WebMapOptions,
        fetch_limit: usize,
        cancellation: &Cancellation,
    ) -> WebMapResult {
        let backend = options
            .backend
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(str::to_ascii_lowercase);
        if let Some(name) = backend.as_deref()
            && !matches!(name, "auto" | "local")
        {
            return WebMapResult::failed(
                url,
                format!("web.map backend `{name}` is not available yet"),
            );
        }

        let scrape_options = WebScrapeOptions {
            formats: vec!["links".into()],
            only_main_content: false,
            backend: options.backend.clone(),
            ..Default::default()
        };
        let scraped = scrape_page(
            client,
            runtime,
            web,
            url,
            &scrape_options,
            fetch_limit,
            cancellation,
        );
        map_scraped_page(scraped, options)
    }

    /// Applies the unified Praxis HTTP request profile (`User-Agent`, `Accept`, `Accept-Language`).
    pub fn apply_profile(
        builder: reqwest::RequestBuilder,
        web: &Web,
        accept: &str,
    ) -> reqwest::RequestBuilder {
        builder
            .header(reqwest::header::USER_AGENT, effective_user_agent(web))
            .header(reqwest::header::ACCEPT, accept)
            .header(reqwest::header::ACCEPT_LANGUAGE, ACCEPT_LANGUAGE)
    }

    /// A fetched text page before HTML conversion or archiving.
    pub struct FetchedPage {
        pub url: String,
        pub final_url: String,
        pub status: u16,
        pub content_type: String,
        pub body: String,
        /// The page had more than the bytes that were read.
        pub cut: bool,
    }

    /// GET one http or https URL and follow its redirects. The host makes the
    /// request, so the network rules that bind the interpreter do not apply.
    /// The body is read up to `limit` bytes, and only when it is text.
    pub(crate) fn fetch_page(
        client: &reqwest::Client,
        runtime: &tokio::runtime::Runtime,
        web: &Web,
        url: &str,
        limit: usize,
        cancellation: &Cancellation,
    ) -> Result<FetchedPage> {
        let target = url::Url::parse(url).map_err(|error| format!("web.fetch url: {error}"))?;
        if !matches!(target.scheme(), "http" | "https") {
            return Err(format!(
                "web.fetch accepts http and https urls, not {}",
                target.scheme()
            )
            .into());
        }
        runtime.block_on(async {
            let request = async {
                let mut response = apply_profile(client.get(target), web, PAGE_ACCEPT)
                    .send()
                    .await?;
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                if !content_type.as_deref().is_some_and(textual) {
                    return Err(format!(
                        "web.fetch reads text, not {}",
                        content_type
                            .as_deref()
                            .unwrap_or("a page without a Content-Type")
                    )
                    .into());
                }
                let content_type = content_type.unwrap_or_default();
                let mut bytes = Vec::new();
                while bytes.len() <= limit {
                    let Some(chunk) = response.chunk().await? else {
                        break;
                    };
                    bytes.extend_from_slice(&chunk);
                }
                let cut = bytes.len() > limit;
                bytes.truncate(limit);
                Ok::<_, Box<dyn std::error::Error>>(FetchedPage {
                    url: url.to_owned(),
                    final_url: response.url().to_string(),
                    status: response.status().as_u16(),
                    cut,
                    body: decode(&bytes, &content_type),
                    content_type,
                })
            };
            tokio::select! {
                fetched = request => Ok(fetched?),
                () = cancellation.cancelled() => Err("turn cancelled".into()),
            }
        })
    }

    /// Whether a `Content-Type` says the body is text a program can read.
    pub(crate) fn textual(kind: &str) -> bool {
        let kind = kind
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let (nature, subtype) = kind.split_once('/').unwrap_or((kind.as_str(), ""));
        nature == "text"
            || ["json", "xml", "javascript", "yaml"]
                .iter()
                .any(|known| subtype.ends_with(known))
    }

    /// The bytes of a page as text, decoded the way its `Content-Type` says and
    /// as UTF-8 otherwise.
    pub(crate) fn decode(bytes: &[u8], kind: &str) -> String {
        let charset = kind.split(';').find_map(|part| {
            let (name, label) = part.trim().split_once('=')?;
            name.eq_ignore_ascii_case("charset")
                .then(|| encoding_rs::Encoding::for_label(label.trim_matches('"').as_bytes()))
                .flatten()
        });
        let encoding = encoding_rs::Encoding::for_bom(bytes)
            .map_or(charset.unwrap_or(encoding_rs::UTF_8), |(encoding, _)| {
                encoding
            });
        encoding.decode(bytes).0.into_owned()
    }
}

#[cfg(all(feature = "local", test))]
pub(crate) use local::extract_links;
#[cfg(feature = "local")]
pub use local::{FetchedPage, apply_profile};
#[cfg(feature = "local")]
pub(crate) use local::{ScrapedPage, fetch_page, map_site, scrape_page, truncate_utf8};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_defaults_and_honors_override() {
        let default_ua = default_user_agent();
        assert!(default_ua.starts_with("Mozilla/5.0 (compatible; Praxis/"));
        assert!(default_ua.contains(env!("CARGO_PKG_VERSION")));

        let mut web = Web::default();
        assert_eq!(effective_user_agent(&web), default_ua);

        web.user_agent = Some("   ".into());
        assert_eq!(effective_user_agent(&web), default_ua);

        web.user_agent = Some("  CustomAgent/1.2  ".into());
        assert_eq!(effective_user_agent(&web), "CustomAgent/1.2");
    }

    #[test]
    fn error_excerpt_collapses_whitespace_and_truncates_utf8() {
        assert_eq!(error_excerpt("  hello\n\t  world  ", 20), "hello world");
        assert_eq!(error_excerpt("你好世界abc", 4), "你好世界...");
        assert_eq!(error_excerpt("short", 0), "");
        assert_eq!(error_excerpt("   \n\t  ", 10), "");
    }

    #[cfg(feature = "local")]
    #[test]
    fn scrapes_html_metadata_main_content_and_links() {
        let html = r#"
<!doctype html>
<html lang="en-US">
<head>
  <meta content="Fallback OG Title" property="og:title">
  <meta content='Page &amp; summary &quot;here&quot;' name="description">
  <link href="/docs/guide" rel="canonical">
  <title>Real &amp; Title</title>
</head>
<body>
  <header>Site Header</header>
  <nav><a href="/nav">Nav Link</a></nav>
  <main>
    <div class="cookie-banner">Accept cookies</div>
    <div role="banner">Top promo</div>
    <h1>Welcome</h1>
    <p>Hello world from main.</p>
    <a href="/about?a=1&amp;b=2" title="About &amp; More"><span>About</span></a>
    <a href="https://example.com/about?a=1&amp;b=2">About Dup</a>
    <a href="javascript:void(0)">JS</a>
    <a href="mailto:test@example.com">Mail</a>
    <a href="file:///etc/passwd">File</a>
    <a href="   ">Empty</a>
    <script>var bad = '<a href="/from-js">no</a>';</script>
    <style>.hidden { display: none; }</style>
    <aside>Sidebar note</aside>
  </main>
  <footer>Site Footer</footer>
</body>
</html>
"#;
        let page = FetchedPage {
            url: "https://example.com/start".into(),
            final_url: "https://example.com/docs/intro".into(),
            status: 200,
            content_type: "text/html; charset=utf-8".into(),
            body: html.into(),
            cut: false,
        };
        let opts = WebScrapeOptions {
            formats: vec!["markdown".into(), "html".into(), "links".into()],
            only_main_content: true,
            ..Default::default()
        };
        let scraped =
            local::scrape_fetched_page(page, &local::parse_formats(&opts.formats).unwrap(), &opts);
        let r = scraped.result;
        assert!(r.ok);
        assert_eq!(r.backend, "local");
        assert_eq!(r.title.as_deref(), Some("Real & Title"));
        assert_eq!(r.description.as_deref(), Some("Page & summary \"here\""));
        assert_eq!(
            r.canonical.as_deref(),
            Some("https://example.com/docs/guide")
        );
        assert_eq!(r.language.as_deref(), Some("en-US"));

        let md = r.markdown.unwrap();
        assert!(md.contains("Welcome"), "{md}");
        assert!(md.contains("Hello world from main."), "{md}");
        assert!(!md.contains("Site Header"), "{md}");
        assert!(!md.contains("Nav Link"), "{md}");
        assert!(!md.contains("Site Footer"), "{md}");
        assert!(!md.contains("Sidebar note"), "{md}");
        assert!(!md.contains("Accept cookies"), "{md}");
        assert!(!md.contains("Top promo"), "{md}");
        assert!(!md.contains("var bad"), "{md}");
        assert!(!md.contains(".hidden"), "{md}");

        let links = r.links;
        assert_eq!(links.len(), 2, "{links:?}");
        assert_eq!(links[0].url, "https://example.com/nav");
        assert_eq!(links[1].url, "https://example.com/about?a=1&b=2");
        assert_eq!(links[1].text.as_deref(), Some("About"));
        assert_eq!(links[1].title.as_deref(), Some("About & More"));
    }

    #[cfg(feature = "local")]
    #[test]
    fn missing_metadata_keeps_body_and_honors_base_and_link_upgrade() {
        let html = r#"
<html>
<head><base href="https://docs.example.org/v2/"></head>
<body>
  <article>
    <p>Article body survives without metadata.</p>
    <a href="ref"></a>
    <a href="https://docs.example.org/v2/ref" title="Ref Title">Reference</a>
  </article>
</body>
</html>
"#;
        let base = url::Url::parse("https://example.com/old").unwrap();
        let links = extract_links(html, &base);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "https://docs.example.org/v2/ref");
        assert_eq!(links[0].text.as_deref(), Some("Reference"));
        assert_eq!(links[0].title.as_deref(), Some("Ref Title"));

        let page = FetchedPage {
            url: "https://example.com/old".into(),
            final_url: "https://example.com/old".into(),
            status: 200,
            content_type: "text/html".into(),
            body: html.into(),
            cut: false,
        };
        let opts = WebScrapeOptions {
            only_main_content: true,
            ..Default::default()
        };
        let r =
            local::scrape_fetched_page(page, &local::parse_formats(&opts.formats).unwrap(), &opts)
                .result;
        assert!(r.ok);
        assert_eq!(r.title, None);
        assert_eq!(r.description, None);
        assert_eq!(r.canonical, None);
        assert_eq!(r.language, None);
        assert!(
            r.markdown
                .as_deref()
                .unwrap()
                .contains("Article body survives without metadata.")
        );
    }

    #[cfg(feature = "local")]
    #[test]
    fn include_and_exclude_tags_and_json_and_utf8_truncation() {
        let html = r#"
<main>
  <section class="keep"><div>Keep <b>this</b></div></section>
  <article>Skip article</article>
  <section class="drop"><span class="note">Drop note</span><p>Stay</p></section>
</main>
"#;
        let page = FetchedPage {
            url: "https://example.com/".into(),
            final_url: "https://example.com/".into(),
            status: 200,
            content_type: "text/html".into(),
            body: html.into(),
            cut: false,
        };
        let opts = WebScrapeOptions {
            formats: vec!["markdown".into()],
            only_main_content: false,
            include_tags: vec!["SECTION".into(), "bad_tag!".into()],
            exclude_tags: vec!["span".into()],
            ..Default::default()
        };
        let md =
            local::scrape_fetched_page(page, &local::parse_formats(&opts.formats).unwrap(), &opts)
                .result
                .markdown
                .unwrap();
        assert!(md.contains("Keep"), "{md}");
        assert!(md.contains("Stay"), "{md}");
        assert!(!md.contains("Skip article"), "{md}");
        assert!(!md.contains("Drop note"), "{md}");

        let json_page = FetchedPage {
            url: "https://example.com/data.json".into(),
            final_url: "https://example.com/data.json".into(),
            status: 200,
            content_type: "application/json".into(),
            body: r#"{"ok":true}"#.into(),
            cut: false,
        };
        let json_opts = WebScrapeOptions {
            formats: vec!["markdown".into(), "html".into(), "links".into()],
            only_main_content: true,
            ..Default::default()
        };
        let r = local::scrape_fetched_page(
            json_page,
            &local::parse_formats(&json_opts.formats).unwrap(),
            &json_opts,
        )
        .result;
        assert!(r.ok);
        assert_eq!(r.markdown.as_deref(), Some(r#"{"ok":true}"#));
        assert_eq!(r.html, None);
        assert!(r.links.is_empty());

        let (slice, cut) = truncate_utf8("你好世界", 5);
        assert_eq!(slice, "你");
        assert!(cut);
        let (slice, cut) = truncate_utf8("abc", 10);
        assert_eq!(slice, "abc");
        assert!(!cut);
    }

    #[cfg(feature = "local")]
    #[test]
    fn map_normalizes_urls_dedups_and_filters_same_origin() {
        let scraped = ScrapedPage {
            result: WebScrapeResult {
                ok: true,
                backend: "local".into(),
                url: "https://example.com/start".into(),
                final_url: "https://example.com/docs/".into(),
                status: 200,
                content_type: "text/html".into(),
                title: Some("Docs Home".into()),
                description: Some("Site documentation".into()),
                canonical: Some("https://example.com/docs?b=2&a=1&a=1#top".into()),
                links: vec![
                    WebLink {
                        url: "https://example.com/docs/#section".into(),
                        text: Some("Self Dup".into()),
                        title: None,
                    },
                    WebLink {
                        url: "https://example.com/docs?a=1&b=2#other".into(),
                        text: Some("Canonical Page".into()),
                        title: Some("Query Guide".into()),
                    },
                    WebLink {
                        url: "https://other.example.org/docs/external".into(),
                        text: Some("External".into()),
                        title: None,
                    },
                    WebLink {
                        url: "https://example.com/docs/guide/".into(),
                        text: None,
                        title: Some("Guide Title".into()),
                    },
                    WebLink {
                        url: "https://example.com/docs2/nope".into(),
                        text: Some("Docs2".into()),
                        title: None,
                    },
                    WebLink {
                        url: "https://example.com/blog/post".into(),
                        text: Some("Blog Post".into()),
                        title: None,
                    },
                    WebLink {
                        url: "https://example.com/".into(),
                        text: Some("Root".into()),
                        title: None,
                    },
                ],
                ..Default::default()
            },
            archive_ext: None,
            archive_body: None,
            cut: false,
        };

        let all = local::map_scraped_page(
            ScrapedPage {
                result: scraped.result.clone(),
                archive_ext: None,
                archive_body: None,
                cut: false,
            },
            &WebMapOptions {
                limit: 100,
                ..Default::default()
            },
        );
        assert!(all.ok);
        assert_eq!(all.backend, "local");
        assert!(!all.truncated);
        let urls: Vec<&str> = all.links.iter().map(|e| e.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://example.com/docs",
                "https://example.com/docs?a=1&b=2",
                "https://example.com/docs/guide",
                "https://example.com/docs2/nope",
                "https://example.com/blog/post",
                "https://example.com/",
            ]
        );
        assert_eq!(all.links[0].source, "page");
        assert_eq!(all.links[0].title.as_deref(), Some("Docs Home"));
        assert_eq!(
            all.links[0].description.as_deref(),
            Some("Site documentation")
        );
        // Canonical entry gets title/description filled in from later matching link.
        assert_eq!(all.links[1].source, "canonical");
        assert_eq!(all.links[1].title.as_deref(), Some("Canonical Page"));
        assert_eq!(all.links[1].description.as_deref(), Some("Query Guide"));
        // Link with only title attribute uses it as title and leaves description None.
        assert_eq!(all.links[2].source, "link");
        assert_eq!(all.links[2].title.as_deref(), Some("Guide Title"));
        assert_eq!(all.links[2].description, None);

        // Segment-safe include_paths + exclude_paths
        let filtered = local::map_scraped_page(
            ScrapedPage {
                result: scraped.result.clone(),
                archive_ext: None,
                archive_body: None,
                cut: false,
            },
            &WebMapOptions {
                limit: 100,
                include_paths: vec!["docs/".into()],
                exclude_paths: vec!["/docs/guide".into()],
                ..Default::default()
            },
        );
        let furls: Vec<&str> = filtered.links.iter().map(|e| e.url.as_str()).collect();
        assert_eq!(
            furls,
            vec![
                "https://example.com/docs",
                "https://example.com/docs?a=1&b=2",
            ]
        );

        // Multi-word case-insensitive search across URL, title, description + limit truncation
        let searched = local::map_scraped_page(
            ScrapedPage {
                result: scraped.result.clone(),
                archive_ext: None,
                archive_body: None,
                cut: false,
            },
            &WebMapOptions {
                search: Some("CANONICAL   guide".into()),
                limit: 10,
                ..Default::default()
            },
        );
        assert_eq!(searched.links.len(), 1);
        assert_eq!(searched.links[0].url, "https://example.com/docs?a=1&b=2");
        assert!(!searched.truncated);

        let capped = local::map_scraped_page(
            scraped,
            &WebMapOptions {
                limit: 2,
                ..Default::default()
            },
        );
        assert_eq!(capped.links.len(), 2);
        assert!(capped.truncated);
    }
}
