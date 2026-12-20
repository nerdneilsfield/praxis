//! Shared HTTP request profile, text decoding, and page fetching for web tools.

use crate::config::Web;

/// Browser-compatible `Accept` header for HTML and document fetches.
pub const PAGE_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,application/json;q=0.8,text/plain;q=0.7,*/*;q=0.5";

/// `Accept` header for JSON/text search backend APIs.
pub const API_ACCEPT: &str = "application/json,text/plain;q=0.8,*/*;q=0.5";

/// Default `Accept-Language` header shared across host web requests.
pub const ACCEPT_LANGUAGE: &str = "en-US,en;q=0.9,zh-CN;q=0.8,zh;q=0.7";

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
    use super::{ACCEPT_LANGUAGE, PAGE_ACCEPT, effective_user_agent};
    use crate::{Result, cancel::Cancellation, config::Web};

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

#[cfg(feature = "local")]
pub(crate) use local::fetch_page;
#[cfg(feature = "local")]
pub use local::{FetchedPage, apply_profile};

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
}
