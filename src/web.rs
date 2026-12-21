//! Shared HTTP request profile, text decoding, page fetching, and local scraping for web tools.

use crate::config::Web;
use schemars::JsonSchema;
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
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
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
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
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
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebMapEntry {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub source: String,
}

/// Unified result returned by `web.map`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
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

/// Options for `web.crawl` (MCP passthrough).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WebCrawlOptions {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub job_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub max_depth: Option<usize>,
    #[serde(default)]
    pub include_paths: Vec<String>,
    #[serde(default)]
    pub exclude_paths: Vec<String>,
    #[serde(default)]
    pub backend: Option<String>,
}

/// Unified result returned by `web.crawl`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebCrawlResult {
    pub ok: bool,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<WebScrapeResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_id: Option<String>,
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

/// Truncates `text` to at most `max_bytes` on a UTF-8 char boundary.
#[cfg(feature = "local")]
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

struct RequestedFormats {
    markdown: bool,
    html: bool,
    links: bool,
}

fn parse_formats(formats: &[String]) -> std::result::Result<RequestedFormats, String> {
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

fn normalize_map_url(raw: &str) -> Option<url::Url> {
    let mut parsed = url::Url::parse(raw.trim()).ok()?;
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

fn filter_map_entries(
    entries: Vec<(String, WebMapEntry)>,
    options: &WebMapOptions,
) -> (Vec<WebMapEntry>, bool) {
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
            (include_paths.is_empty() || include_paths.iter().any(|p| path_matches_prefix(path, p)))
                && !exclude_paths.iter().any(|p| path_matches_prefix(path, p))
        })
        .filter(|(_, entry)| matches_search(entry, &tokens))
        .map(|(_, entry)| entry)
        .collect();

    let limit = options.limit.clamp(1, 500);
    let over_limit = links.len() > limit;
    links.truncate(limit);
    (links, over_limit)
}

fn non_empty_str(val: &serde_json::Value) -> Option<String> {
    val.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn looks_like_mcp_envelope(raw: &serde_json::Value) -> bool {
    raw.is_object()
        && (raw.get("content").is_some()
            || raw.get("structuredContent").is_some()
            || raw.get("isError").is_some())
}

fn parse_mcp_links(arr: &[serde_json::Value]) -> Vec<WebLink> {
    let mut links: Vec<WebLink> = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for item in arr {
        let (raw_url, text, title) = if let Some(u) = item.as_str() {
            (Some(u.trim()), None, None)
        } else if let Some(obj) = item.as_object() {
            let u = obj
                .get("url")
                .or_else(|| obj.get("href"))
                .or_else(|| obj.get("link"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim);
            let text = obj.get("text").and_then(non_empty_str);
            let title = obj.get("title").and_then(non_empty_str);
            (u, text, title)
        } else {
            (None, None, None)
        };
        let Some(url) = raw_url.filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        else {
            continue;
        };
        if let Some(&idx) = seen.get(url) {
            if links[idx].text.is_none() {
                links[idx].text = text;
            }
            if links[idx].title.is_none() {
                links[idx].title = title;
            }
        } else {
            seen.insert(url.to_owned(), links.len());
            links.push(WebLink {
                url: url.to_owned(),
                text,
                title,
            });
        }
    }
    links
}

/// Normalizes a CRW/Firecrawl MCP `scrape` result into the unified [`WebScrapeResult`].
pub fn parse_mcp_scrape_result(
    raw: &serde_json::Value,
    backend: &str,
    requested_url: &str,
    options: &WebScrapeOptions,
) -> WebScrapeResult {
    if let Some(error) =
        crate::web_search::mcp_error_message(raw, "MCP web scrape returned isError=true")
    {
        tracing::warn!(
            backend = %backend,
            url = %crate::logging::redact_secrets(requested_url),
            error = %crate::logging::redact_secrets(&error),
            "web.scrape MCP backend returned error"
        );
        return WebScrapeResult {
            ok: false,
            backend: backend.to_owned(),
            url: requested_url.to_owned(),
            error: Some(error),
            ..Default::default()
        };
    }

    let formats = match parse_formats(&options.formats) {
        Ok(f) => f,
        Err(error) => {
            tracing::warn!(
                backend = %backend,
                url = %crate::logging::redact_secrets(requested_url),
                error = %error,
                "web.scrape invalid formats"
            );
            return WebScrapeResult {
                ok: false,
                backend: backend.to_owned(),
                url: requested_url.to_owned(),
                error: Some(error),
                ..Default::default()
            };
        }
    };

    let json_root = crate::web_search::extract_mcp_json(raw)
        .or_else(|| (!looks_like_mcp_envelope(raw) && raw.is_object()).then(|| raw.clone()));

    let Some(root) = json_root else {
        let text = crate::web_search::extract_mcp_text(raw);
        let markdown = formats.markdown.then_some(text).flatten();
        return WebScrapeResult {
            ok: true,
            backend: backend.to_owned(),
            url: requested_url.to_owned(),
            final_url: requested_url.to_owned(),
            status: 200,
            content_type: if markdown.is_some() {
                "text/markdown".into()
            } else {
                String::new()
            },
            markdown,
            ..Default::default()
        };
    };

    let obj = root.get("data").filter(|d| d.is_object()).unwrap_or(&root);

    if obj["success"] == false || root["success"] == false {
        let error = non_empty_str(&obj["error"])
            .or_else(|| non_empty_str(&root["error"]))
            .unwrap_or_else(|| "MCP web scrape reported success=false".into());
        tracing::warn!(
            backend = %backend,
            url = %crate::logging::redact_secrets(requested_url),
            error = %crate::logging::redact_secrets(&error),
            "web.scrape MCP backend reported failure"
        );
        return WebScrapeResult {
            ok: false,
            backend: backend.to_owned(),
            url: requested_url.to_owned(),
            error: Some(error),
            ..Default::default()
        };
    }

    let meta = obj.get("metadata").filter(|m| m.is_object());
    let final_url = non_empty_str(&obj["final_url"])
        .or_else(|| non_empty_str(&obj["finalUrl"]))
        .or_else(|| non_empty_str(&obj["url"]))
        .or_else(|| meta.and_then(|m| non_empty_str(&m["sourceURL"])))
        .or_else(|| meta.and_then(|m| non_empty_str(&m["sourceUrl"])))
        .or_else(|| meta.and_then(|m| non_empty_str(&m["url"])))
        .unwrap_or_else(|| requested_url.to_owned());
    let status = obj["status"]
        .as_u64()
        .or_else(|| obj["statusCode"].as_u64())
        .or_else(|| meta.and_then(|m| m["statusCode"].as_u64()))
        .or_else(|| meta.and_then(|m| m["status"].as_u64()))
        .and_then(|code| u16::try_from(code).ok())
        .unwrap_or(200);
    let markdown = if formats.markdown {
        obj["markdown"]
            .as_str()
            .or_else(|| obj["content"].as_str())
            .or_else(|| obj["text"].as_str())
            .map(str::to_owned)
    } else {
        None
    };
    let html = if formats.html {
        obj["html"]
            .as_str()
            .or_else(|| obj["rawHtml"].as_str())
            .map(str::to_owned)
    } else {
        None
    };
    let links = if formats.links {
        obj.get("links")
            .and_then(serde_json::Value::as_array)
            .or_else(|| obj.get("urls").and_then(serde_json::Value::as_array))
            .map(|arr| parse_mcp_links(arr))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let content_type = non_empty_str(&obj["content_type"])
        .or_else(|| non_empty_str(&obj["contentType"]))
        .or_else(|| meta.and_then(|m| non_empty_str(&m["contentType"])))
        .or_else(|| meta.and_then(|m| non_empty_str(&m["content_type"])))
        .unwrap_or_else(|| {
            if markdown.is_some() {
                "text/markdown".into()
            } else if html.is_some() {
                "text/html".into()
            } else {
                String::new()
            }
        });
    let title =
        non_empty_str(&obj["title"]).or_else(|| meta.and_then(|m| non_empty_str(&m["title"])));
    let description = non_empty_str(&obj["description"])
        .or_else(|| meta.and_then(|m| non_empty_str(&m["description"])));
    let canonical = non_empty_str(&obj["canonical"])
        .or_else(|| meta.and_then(|m| non_empty_str(&m["canonical"])));
    let language = non_empty_str(&obj["language"])
        .or_else(|| meta.and_then(|m| non_empty_str(&m["language"])));

    WebScrapeResult {
        ok: true,
        backend: backend.to_owned(),
        url: requested_url.to_owned(),
        final_url,
        status,
        content_type,
        title,
        description,
        canonical,
        language,
        markdown,
        html,
        links,
        output_id: None,
        truncated: false,
        error: None,
    }
}

/// Normalizes a CRW/Firecrawl MCP `map` result into the unified [`WebMapResult`].
pub fn parse_mcp_map_result(
    raw: &serde_json::Value,
    backend: &str,
    requested_url: &str,
    options: &WebMapOptions,
) -> WebMapResult {
    if let Some(error) =
        crate::web_search::mcp_error_message(raw, "MCP web map returned isError=true")
    {
        tracing::warn!(
            backend = %backend,
            url = %crate::logging::redact_secrets(requested_url),
            error = %crate::logging::redact_secrets(&error),
            "web.map MCP backend returned error"
        );
        return WebMapResult {
            ok: false,
            backend: backend.to_owned(),
            url: requested_url.to_owned(),
            error: Some(error),
            ..Default::default()
        };
    }

    let root = crate::web_search::extract_mcp_json(raw).unwrap_or_else(|| raw.clone());
    if root["success"] == false {
        let error = non_empty_str(&root["error"])
            .unwrap_or_else(|| "MCP web map reported success=false".into());
        tracing::warn!(
            backend = %backend,
            url = %crate::logging::redact_secrets(requested_url),
            error = %crate::logging::redact_secrets(&error),
            "web.map MCP backend reported failure"
        );
        return WebMapResult {
            ok: false,
            backend: backend.to_owned(),
            url: requested_url.to_owned(),
            error: Some(error),
            ..Default::default()
        };
    }

    let final_url = non_empty_str(&root["final_url"])
        .or_else(|| non_empty_str(&root["finalUrl"]))
        .or_else(|| non_empty_str(&root["url"]))
        .unwrap_or_else(|| requested_url.to_owned());
    let status = root["status"]
        .as_u64()
        .or_else(|| root["statusCode"].as_u64())
        .and_then(|code| u16::try_from(code).ok())
        .unwrap_or(200);

    let candidates = root
        .get("links")
        .and_then(serde_json::Value::as_array)
        .or_else(|| root.get("urls").and_then(serde_json::Value::as_array))
        .or_else(|| root.get("data").and_then(serde_json::Value::as_array))
        .or_else(|| {
            root.pointer("/data/links")
                .and_then(serde_json::Value::as_array)
        })
        .or_else(|| {
            root.pointer("/data/urls")
                .and_then(serde_json::Value::as_array)
        })
        .or_else(|| root.as_array());

    let mut entries: Vec<(String, WebMapEntry)> = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for item in candidates.into_iter().flatten() {
        let (raw_url, title, description, source) = if let Some(u) = item.as_str() {
            (Some(u), None, None, "mcp".to_owned())
        } else if let Some(obj) = item.as_object() {
            let u = obj
                .get("url")
                .or_else(|| obj.get("href"))
                .or_else(|| obj.get("link"))
                .and_then(serde_json::Value::as_str);
            let title = obj
                .get("title")
                .and_then(non_empty_str)
                .or_else(|| obj.get("text").and_then(non_empty_str));
            let description = obj.get("description").and_then(non_empty_str);
            let source = obj
                .get("source")
                .and_then(non_empty_str)
                .unwrap_or_else(|| "mcp".into());
            (u, title, description, source)
        } else {
            continue;
        };
        let Some(raw_url) = raw_url else {
            continue;
        };
        let Some(norm) = normalize_map_url(raw_url) else {
            continue;
        };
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
                    source,
                },
            ));
        }
    }

    let (links, truncated) = filter_map_entries(entries, options);
    WebMapResult {
        ok: true,
        backend: backend.to_owned(),
        url: requested_url.to_owned(),
        final_url,
        status,
        links,
        truncated,
        error: None,
    }
}

/// Normalizes a CRW/Firecrawl MCP `crawl` or `crawl_status` result into [`WebCrawlResult`].
pub fn parse_mcp_crawl_result(
    raw: &serde_json::Value,
    backend: &str,
    requested_url: Option<&str>,
    requested_job_id: Option<&str>,
) -> WebCrawlResult {
    if let Some(error) =
        crate::web_search::mcp_error_message(raw, "MCP web crawl returned isError=true")
    {
        tracing::warn!(
            backend = %backend,
            url = ?requested_url.map(crate::logging::redact_secrets),
            job_id = ?requested_job_id,
            error = %crate::logging::redact_secrets(&error),
            "web.crawl MCP backend returned error"
        );
        return WebCrawlResult {
            ok: false,
            backend: backend.to_owned(),
            url: requested_url.map(str::to_owned),
            job_id: requested_job_id.map(str::to_owned),
            error: Some(error),
            ..Default::default()
        };
    }

    let root = crate::web_search::extract_mcp_json(raw).unwrap_or_else(|| raw.clone());
    let obj = root.get("data").filter(|d| d.is_object()).unwrap_or(&root);

    let job_id = non_empty_str(&obj["job_id"])
        .or_else(|| non_empty_str(&obj["jobId"]))
        .or_else(|| non_empty_str(&obj["id"]))
        .or_else(|| non_empty_str(&root["job_id"]))
        .or_else(|| non_empty_str(&root["jobId"]))
        .or_else(|| non_empty_str(&root["id"]))
        .or_else(|| requested_job_id.map(str::to_owned));
    let status = non_empty_str(&obj["status"])
        .or_else(|| non_empty_str(&obj["state"]))
        .or_else(|| non_empty_str(&root["status"]))
        .or_else(|| non_empty_str(&root["state"]));
    let total = obj["total"]
        .as_u64()
        .or_else(|| root["total"].as_u64())
        .and_then(|n| usize::try_from(n).ok());
    let completed = obj["completed"]
        .as_u64()
        .or_else(|| root["completed"].as_u64())
        .and_then(|n| usize::try_from(n).ok());
    let url = non_empty_str(&obj["url"])
        .or_else(|| non_empty_str(&root["url"]))
        .or_else(|| requested_url.map(str::to_owned));

    let raw_pages = obj
        .get("pages")
        .and_then(serde_json::Value::as_array)
        .or_else(|| obj.get("results").and_then(serde_json::Value::as_array))
        .or_else(|| obj.get("data").and_then(serde_json::Value::as_array))
        .or_else(|| root.get("pages").and_then(serde_json::Value::as_array))
        .or_else(|| root.get("results").and_then(serde_json::Value::as_array))
        .or_else(|| root.get("data").and_then(serde_json::Value::as_array));

    if (obj["success"] == false || root["success"] == false)
        && job_id.is_none()
        && raw_pages.is_none()
    {
        let error = non_empty_str(&obj["error"])
            .or_else(|| non_empty_str(&root["error"]))
            .unwrap_or_else(|| "MCP web crawl reported success=false".into());
        tracing::warn!(
            backend = %backend,
            url = ?url.as_deref().map(crate::logging::redact_secrets),
            job_id = ?job_id,
            error = %crate::logging::redact_secrets(&error),
            "web.crawl MCP backend reported failure"
        );
        return WebCrawlResult {
            ok: false,
            backend: backend.to_owned(),
            url,
            job_id,
            status,
            error: Some(error),
            ..Default::default()
        };
    }

    let page_opts = WebScrapeOptions {
        formats: vec!["markdown".into(), "links".into()],
        ..Default::default()
    };
    let pages: Vec<WebScrapeResult> = raw_pages
        .into_iter()
        .flatten()
        .map(|item| {
            let item_url = non_empty_str(&item["url"])
                .or_else(|| item.pointer("/metadata/sourceURL").and_then(non_empty_str))
                .or_else(|| url.clone())
                .unwrap_or_default();
            parse_mcp_scrape_result(item, backend, &item_url, &page_opts)
        })
        .collect();

    WebCrawlResult {
        ok: true,
        backend: backend.to_owned(),
        url,
        job_id,
        status,
        total,
        completed,
        pages,
        output_id: None,
        truncated: false,
        error: None,
    }
}

#[cfg(feature = "local")]
mod local {
    use super::{
        ACCEPT_LANGUAGE, PAGE_ACCEPT, RequestedFormats, WebLink, WebMapEntry, WebMapOptions,
        WebMapResult, WebScrapeOptions, WebScrapeResult, effective_user_agent, error_excerpt,
        filter_map_entries, normalize_map_url, parse_formats,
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
                        tracing::warn!(
                            backend = "local",
                            url = %crate::logging::redact_secrets(&page.url),
                            error = %error,
                            "web.scrape markdown conversion failed"
                        );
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
            tracing::warn!(
                backend = %name,
                url = %crate::logging::redact_secrets(url),
                "web.scrape backend selection failed"
            );
            return ScrapedPage::failed(
                url,
                format!("web.scrape backend `{name}` is not available yet"),
            );
        }

        let formats = match parse_formats(&options.formats) {
            Ok(f) => f,
            Err(error) => {
                tracing::warn!(
                    backend = "local",
                    url = %crate::logging::redact_secrets(url),
                    error = %error,
                    "web.scrape invalid formats"
                );
                return ScrapedPage::failed(url, error);
            }
        };

        let target = match url::Url::parse(url) {
            Ok(parsed) => parsed,
            Err(error) => {
                tracing::warn!(
                    backend = "local",
                    url = %crate::logging::redact_secrets(url),
                    error = %error,
                    "web.scrape invalid URL"
                );
                return ScrapedPage::failed(url, format!("web.scrape url: {error}"));
            }
        };
        if !matches!(target.scheme(), "http" | "https") {
            tracing::warn!(
                backend = "local",
                url = %crate::logging::redact_secrets(url),
                scheme = %target.scheme(),
                "web.scrape rejected non-http(s) URL"
            );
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
            tracing::warn!(
                backend = "local",
                url = %crate::logging::redact_secrets(&scraped.result.url),
                final_url = %crate::logging::redact_secrets(&scraped.result.final_url),
                "web.map could not parse final URL as http/https"
            );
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

        let (links, over_limit) = filter_map_entries(entries, options);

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
            tracing::warn!(
                backend = %name,
                url = %crate::logging::redact_secrets(url),
                "web.map backend selection failed"
            );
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
        let target = url::Url::parse(url).map_err(|error| {
            tracing::warn!(
                url = %crate::logging::redact_secrets(url),
                error = %error,
                "web.fetch invalid URL"
            );
            format!("web.fetch url: {error}")
        })?;
        if !matches!(target.scheme(), "http" | "https") {
            tracing::warn!(
                url = %crate::logging::redact_secrets(url),
                scheme = %target.scheme(),
                "web.fetch rejected non-http(s) URL"
            );
            return Err(format!(
                "web.fetch accepts http and https urls, not {}",
                target.scheme()
            )
            .into());
        }
        let redacted_url = crate::logging::redact_secrets(url);
        runtime.block_on(async {
            let request = async {
                let mut response = match apply_profile(client.get(target), web, PAGE_ACCEPT)
                    .send()
                    .await
                {
                    Ok(resp) => resp,
                    Err(err) => {
                        let err_str = err.to_string();
                        let redacted_err = crate::logging::redact_secrets(&err_str);
                        if err.is_timeout() {
                            tracing::warn!(
                                url = %redacted_url,
                                error = %redacted_err,
                                "web.fetch HTTP request timed out"
                            );
                        } else {
                            tracing::warn!(
                                url = %redacted_url,
                                error = %redacted_err,
                                "web.fetch HTTP request failed"
                            );
                        }
                        return Err(err.into());
                    }
                };
                let status = response.status().as_u16();
                let final_url = response.url().to_string();
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                if !content_type.as_deref().is_some_and(textual) {
                    tracing::debug!(
                        url = %redacted_url,
                        status,
                        content_type = ?content_type,
                        "web.fetch rejected non-text content-type"
                    );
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
                    match response.chunk().await {
                        Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
                        Ok(None) => break,
                        Err(err) => {
                            let err_str = err.to_string();
                            let redacted_err = crate::logging::redact_secrets(&err_str);
                            tracing::warn!(
                                url = %redacted_url,
                                status,
                                is_timeout = err.is_timeout(),
                                error = %redacted_err,
                                "web.fetch response body read failed"
                            );
                            return Err(err.into());
                        }
                    }
                }
                let cut = bytes.len() > limit;
                bytes.truncate(limit);
                if status >= 400 {
                    tracing::warn!(
                        url = %redacted_url,
                        final_url = %crate::logging::redact_secrets(&final_url),
                        status,
                        "web.fetch returned HTTP error status"
                    );
                } else {
                    tracing::debug!(
                        url = %redacted_url,
                        final_url = %crate::logging::redact_secrets(&final_url),
                        status,
                        cut,
                        "web.fetch completed"
                    );
                }
                Ok::<_, Box<dyn std::error::Error>>(FetchedPage {
                    url: url.to_owned(),
                    final_url,
                    status,
                    cut,
                    body: decode(&bytes, &content_type),
                    content_type,
                })
            };
            tokio::select! {
                fetched = request => Ok(fetched?),
                () = cancellation.cancelled() => {
                    tracing::debug!(url = %redacted_url, "web.fetch cancelled");
                    Err("turn cancelled".into())
                }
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
pub(crate) use local::{ScrapedPage, fetch_page, map_site, scrape_page};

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
            local::scrape_fetched_page(page, &parse_formats(&opts.formats).unwrap(), &opts);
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
            local::scrape_fetched_page(page, &parse_formats(&opts.formats).unwrap(), &opts).result;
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
        let md = local::scrape_fetched_page(page, &parse_formats(&opts.formats).unwrap(), &opts)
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
            &parse_formats(&json_opts.formats).unwrap(),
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

    #[test]
    fn parse_mcp_scrape_handles_firecrawl_crw_plain_text_and_errors() {
        let fc = serde_json::json!({
            "structuredContent": {
                "data": {
                    "markdown": "# Hello",
                    "html": "<h1>Hello</h1>",
                    "links": [
                        "https://example.com/a",
                        {"url": "https://example.com/a", "text": "Link A", "title": "Title A"},
                        "javascript:void(0)"
                    ],
                    "metadata": {
                        "title": "Hello Page",
                        "description": "Summary",
                        "sourceURL": "https://example.com/final",
                        "canonical": "https://example.com/canon",
                        "language": "en",
                        "statusCode": 201
                    }
                }
            }
        });
        let opts = WebScrapeOptions {
            formats: vec!["markdown".into(), "html".into(), "links".into()],
            ..Default::default()
        };
        let r = parse_mcp_scrape_result(
            &fc,
            "mcp:crw:crw_scrape",
            "https://example.com/start",
            &opts,
        );
        assert!(r.ok);
        assert_eq!(r.backend, "mcp:crw:crw_scrape");
        assert_eq!(r.final_url, "https://example.com/final");
        assert_eq!(r.status, 201);
        assert_eq!(r.title.as_deref(), Some("Hello Page"));
        assert_eq!(r.description.as_deref(), Some("Summary"));
        assert_eq!(r.canonical.as_deref(), Some("https://example.com/canon"));
        assert_eq!(r.language.as_deref(), Some("en"));
        assert_eq!(r.markdown.as_deref(), Some("# Hello"));
        assert_eq!(r.html.as_deref(), Some("<h1>Hello</h1>"));
        assert_eq!(r.links.len(), 1);
        assert_eq!(r.links[0].url, "https://example.com/a");
        assert_eq!(r.links[0].text.as_deref(), Some("Link A"));
        assert_eq!(r.links[0].title.as_deref(), Some("Title A"));

        let plain = serde_json::json!({
            "content": [{"type": "text", "text": "# Plain MD"}]
        });
        let pr = parse_mcp_scrape_result(
            &plain,
            "mcp:crw:crw_scrape",
            "https://example.com/plain",
            &WebScrapeOptions::default(),
        );
        assert!(pr.ok);
        assert_eq!(pr.markdown.as_deref(), Some("# Plain MD"));
        assert_eq!(pr.content_type, "text/markdown");

        let err = serde_json::json!({
            "isError": true,
            "content": [{"type": "text", "text": "blocked by upstream"}]
        });
        let er = parse_mcp_scrape_result(
            &err,
            "mcp:crw:crw_scrape",
            "https://example.com/err",
            &WebScrapeOptions::default(),
        );
        assert!(!er.ok);
        assert_eq!(er.backend, "mcp:crw:crw_scrape");
        assert_eq!(er.error.as_deref(), Some("blocked by upstream"));
    }

    #[test]
    fn parse_mcp_map_normalizes_strings_objects_and_filters() {
        let raw = serde_json::json!({
            "content": [{
                "type": "text",
                "text": serde_json::json!({
                    "links": [
                        "https://example.com/docs/",
                        {"url": "https://example.com/docs#top", "title": "Docs", "description": "All docs", "source": "sitemap"},
                        {"url": "https://example.com/docs/old", "title": "Old"},
                        {"url": "https://example.com/blog/post", "title": "Blog"}
                    ]
                }).to_string()
            }]
        });
        let mapped = parse_mcp_map_result(
            &raw,
            "mcp:crw:crw_map",
            "https://example.com/",
            &WebMapOptions {
                include_paths: vec!["/docs".into()],
                exclude_paths: vec!["/docs/old".into()],
                search: Some("docs".into()),
                limit: 10,
                ..Default::default()
            },
        );
        assert!(mapped.ok);
        assert_eq!(mapped.backend, "mcp:crw:crw_map");
        assert_eq!(mapped.links.len(), 1);
        assert_eq!(mapped.links[0].url, "https://example.com/docs");
        assert_eq!(mapped.links[0].title.as_deref(), Some("Docs"));
        assert_eq!(mapped.links[0].description.as_deref(), Some("All docs"));

        let err =
            serde_json::json!({"isError": true, "content": [{"type": "text", "text": "map boom"}]});
        let em = parse_mcp_map_result(
            &err,
            "mcp:crw:crw_map",
            "https://example.com/",
            &WebMapOptions::default(),
        );
        assert!(!em.ok);
        assert_eq!(em.error.as_deref(), Some("map boom"));
    }

    #[test]
    fn parse_mcp_crawl_handles_start_status_and_error() {
        let start = serde_json::json!({
            "content": [{"type": "text", "text": r#"{"id":"job-123","status":"queued"}"#}]
        });
        let sr = parse_mcp_crawl_result(
            &start,
            "mcp:crw:crw_crawl",
            Some("https://example.com"),
            None,
        );
        assert!(sr.ok);
        assert_eq!(sr.job_id.as_deref(), Some("job-123"));
        assert_eq!(sr.status.as_deref(), Some("queued"));
        assert_eq!(sr.url.as_deref(), Some("https://example.com"));
        assert!(sr.pages.is_empty());

        let status = serde_json::json!({
            "structuredContent": {
                "job_id": "job-123",
                "status": "completed",
                "total": 2,
                "completed": 2,
                "data": [
                    {"url": "https://example.com/a", "markdown": "# A", "metadata": {"title": "Page A"}},
                    {"url": "https://example.com/b", "markdown": "# B", "metadata": {"title": "Page B"}}
                ]
            }
        });
        let done =
            parse_mcp_crawl_result(&status, "mcp:crw:crw_crawl_status", None, Some("job-123"));
        assert!(done.ok);
        assert_eq!(done.job_id.as_deref(), Some("job-123"));
        assert_eq!(done.status.as_deref(), Some("completed"));
        assert_eq!(done.total, Some(2));
        assert_eq!(done.completed, Some(2));
        assert_eq!(done.pages.len(), 2);
        assert_eq!(done.pages[0].title.as_deref(), Some("Page A"));
        assert_eq!(done.pages[1].markdown.as_deref(), Some("# B"));

        let err = serde_json::json!({"isError": true, "content": [{"type": "text", "text": "crawl failed"}]});
        let er = parse_mcp_crawl_result(&err, "mcp:crw:crw_crawl_status", None, Some("job-123"));
        assert!(!er.ok);
        assert_eq!(er.error.as_deref(), Some("crawl failed"));
    }
}
