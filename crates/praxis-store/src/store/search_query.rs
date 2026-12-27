use super::Result;
use praxis_config::logging::parse_time_bound;
use praxis_protocol::protocol::SearchSort;
use std::collections::BTreeSet;

/// A single normalized search token mapped back to its UTF-8 byte span in the source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenSpan {
    pub token: String,
    pub start: usize,
    pub end: usize,
}

/// A compiled term matcher used both for FTS5 query emission and snippet highlighting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermMatcher {
    pub tokens: Vec<String>,
    /// Allow prefix matching when `tokens.len() == 1` (unquoted ASCII/alnum terms of len >= 2).
    pub prefix: bool,
}

impl TermMatcher {
    pub fn to_fts(&self) -> String {
        let mut out =
            String::with_capacity(self.tokens.iter().map(|t| t.len() + 1).sum::<usize>() + 4);
        out.push('"');
        for (i, tok) in self.tokens.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            for ch in tok.chars() {
                if ch == '"' {
                    out.push('"');
                }
                out.push(ch);
            }
        }
        out.push('"');
        if self.prefix && self.tokens.len() == 1 {
            out.push('*');
        }
        out
    }

    pub fn matches_slice(&self, spans: &[TokenSpan]) -> Option<(usize, usize)> {
        let n = self.tokens.len();
        if n == 0 || spans.len() < n {
            return None;
        }
        if self.prefix && n == 1 {
            if spans[0].token.starts_with(&self.tokens[0]) {
                return Some((spans[0].start, spans[0].end));
            }
            return None;
        }
        for (tok, span) in self.tokens.iter().zip(spans.iter()) {
            if span.token != *tok {
                return None;
            }
        }
        Some((spans[0].start, spans[n - 1].end))
    }
}

/// Structured result of parsing a raw search query string.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    pub contains: Option<String>,
    pub positive: Vec<TermMatcher>,
    pub negative: Vec<TermMatcher>,
    pub kinds: Vec<String>,
    pub session_id: Option<String>,
    pub project: Option<String>,
    pub group: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub sort: Option<SearchSort>,
}

impl ParsedQuery {
    /// Emit a safe FTS5 `MATCH` expression when positive terms exist.
    pub fn to_fts_match(&self) -> Option<String> {
        if self.positive.is_empty() {
            return None;
        }
        let mut parts = Vec::with_capacity(self.positive.len() + self.negative.len() * 2);
        for term in &self.positive {
            parts.push(term.to_fts());
        }
        for term in &self.negative {
            parts.push("NOT".to_owned());
            parts.push(term.to_fts());
        }
        Some(parts.join(" "))
    }
}

/// Validated, merged search parameters ready for authorization and SQL execution.
#[derive(Debug, Clone)]
pub struct ResolvedSearch {
    pub contains: Option<String>,
    pub include_bots: bool,
    pub session_ids: Option<Vec<String>>,
    pub workspace: Option<String>,
    pub positive: Vec<TermMatcher>,
    pub negative: Vec<TermMatcher>,
    pub fts_match: Option<String>,
    pub session_id: Option<String>,
    pub project: Option<String>,
    pub group: Option<String>,
    pub kinds: Option<Vec<String>>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub sort: SearchSort,
    pub before: Option<i64>,
    pub limit: i64,
}

impl ResolvedSearch {
    pub fn matches_body(&self, title: &str) -> bool {
        if self.positive.is_empty() {
            return !self.has_negative_match(title);
        }
        let spans = tokenize_spans(title);
        self.positive.iter().all(|term| {
            spans
                .windows(term.tokens.len())
                .any(|part| term.matches_slice(part).is_some())
        }) && !self.has_negative_match(title)
    }

    pub fn has_negative_match(&self, body: &str) -> bool {
        if self.negative.is_empty() {
            return false;
        }
        let spans = tokenize_spans(body);
        for term in &self.negative {
            let n = term.tokens.len();
            if n == 0 || spans.len() < n {
                continue;
            }
            for i in 0..=spans.len() - n {
                if term.matches_slice(&spans[i..]).is_some() {
                    return true;
                }
            }
        }
        false
    }
}

const VALID_KINDS: [&str; 7] = [
    "title", "question", "answer", "report", "error", "tool", "output",
];

pub fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11FF}'
            | '\u{3040}'..='\u{309F}'
            | '\u{30A0}'..='\u{30FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2EE5F}'
            | '\u{30000}'..='\u{323AF}'
    )
}

/// Tokenize text into a sequential stream of normalized tokens with byte spans.
/// - Each CJK character becomes its own single-character token.
/// - Non-CJK alphanumeric runs split on camelCase/PascalCase/ACRONYMWord boundaries
///   and separators (`_`, `-`, `::`, `/`, `.`, whitespace, punctuation).
pub fn tokenize_spans(text: &str) -> Vec<TokenSpan> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (byte_start, ch) = chars[i];
        if is_cjk(ch) {
            let end = byte_start + ch.len_utf8();
            out.push(TokenSpan {
                token: ch.to_lowercase().to_string(),
                start: byte_start,
                end,
            });
            i += 1;
            continue;
        }
        if ch.is_alphanumeric() {
            let mut j = i + 1;
            while j < chars.len() {
                let (_, prev) = chars[j - 1];
                let (_, cur) = chars[j];
                if is_cjk(cur) || !cur.is_alphanumeric() {
                    break;
                }
                let next = chars.get(j + 1).map(|&(_, c)| c);
                let camel_boundary = (prev.is_lowercase() && cur.is_uppercase())
                    || ((prev.is_uppercase() || prev.is_ascii_digit())
                        && cur.is_uppercase()
                        && next.is_some_and(char::is_lowercase));
                if camel_boundary {
                    break;
                }
                j += 1;
            }
            let byte_end = chars[j - 1].0 + chars[j - 1].1.len_utf8();
            let slice = &text[byte_start..byte_end];
            out.push(TokenSpan {
                token: slice.to_lowercase(),
                start: byte_start,
                end: byte_end,
            });
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

/// Produce the space-separated token stream stored in `events_fts.tokens`.
pub fn tokenize_for_fts(text: &str) -> String {
    tokenize_spans(text)
        .into_iter()
        .map(|s| s.token)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse a raw search query into positive/negative terms and inline structured filters.
/// Never passes raw user input to SQLite FTS5.
pub fn parse_search_query(raw: &str) -> Result<ParsedQuery> {
    let mut parsed = ParsedQuery::default();
    let bytes = raw.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        // Skip whitespace.
        while pos < bytes.len() && raw[pos..].starts_with(char::is_whitespace) {
            pos += raw[pos..].chars().next().unwrap().len_utf8();
        }
        if pos >= bytes.len() {
            break;
        }

        // Handle negation prefix `-`.
        let negated = if raw[pos..].starts_with('-')
            && raw[pos + 1..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace())
        {
            pos += 1;
            true
        } else {
            false
        };

        // Quoted phrase: "..." or -"..."
        if raw[pos..].starts_with('"') {
            let (phrase, next_pos) = read_quoted(raw, pos);
            pos = next_pos;
            push_phrase(&mut parsed, phrase, negated);
            continue;
        }

        // Read until whitespace, allowing quoted value immediately after `key:`.
        let start = pos;
        let mut saw_filter = false;
        if !negated {
            let rest = &raw[pos..];
            if let Some(colon) = rest.find(':') {
                let before_ws = rest[..colon].chars().all(|c| !c.is_whitespace());
                let key = &rest[..colon];
                if before_ws && is_filter_key(key) {
                    let val_start = pos + colon + 1;
                    let (val, next_pos) = if raw[val_start..].starts_with('"') {
                        read_quoted(raw, val_start)
                    } else {
                        read_word(raw, val_start)
                    };
                    pos = next_pos;
                    apply_filter(&mut parsed, key, val)?;
                    saw_filter = true;
                }
            }
        }
        if saw_filter {
            continue;
        }

        let (word, next_pos) = read_word(raw, start);
        pos = next_pos;
        push_unquoted(&mut parsed, word, negated);
    }

    Ok(parsed)
}

fn is_filter_key(key: &str) -> bool {
    matches!(
        key,
        "kind" | "session" | "project" | "group" | "since" | "until" | "sort" | "contains"
    )
}

fn read_quoted(raw: &str, quote_pos: usize) -> (&str, usize) {
    let inner_start = quote_pos + 1;
    let rest = &raw[inner_start..];
    if let Some(rel_end) = rest.find('"') {
        (&rest[..rel_end], inner_start + rel_end + 1)
    } else {
        (rest, raw.len())
    }
}

fn read_word(raw: &str, start: usize) -> (&str, usize) {
    let rest = &raw[start..];
    let len = rest
        .char_indices()
        .find(|&(_, c)| c.is_whitespace())
        .map_or(rest.len(), |(i, _)| i);
    (&rest[..len], start + len)
}

fn set_unique(slot: &mut Option<String>, key: &str, val: &str) -> Result<()> {
    if val.is_empty() {
        return Err(format!("{key}: filter requires a value").into());
    }
    if let Some(existing) = slot {
        if existing != val {
            return Err(format!("conflicting {key} filters").into());
        }
        return Ok(());
    }
    *slot = Some(val.to_owned());
    Ok(())
}

fn validate_kind(kind: &str) -> Result<()> {
    if VALID_KINDS.contains(&kind) {
        Ok(())
    } else {
        Err(format!(
            "invalid kind {kind:?}: expected title, question, answer, report, error, tool or output"
        )
        .into())
    }
}

fn parse_sort(val: &str) -> Result<SearchSort> {
    match val {
        "recent" => Ok(SearchSort::Recent),
        "relevance" => Ok(SearchSort::Relevance),
        _ => Err(format!("invalid sort {val:?}: expected recent or relevance").into()),
    }
}

fn apply_filter(parsed: &mut ParsedQuery, key: &str, raw_val: &str) -> Result<()> {
    let val = raw_val.trim();
    match key {
        "kind" => {
            validate_kind(val)?;
            if !parsed.kinds.iter().any(|k| k == val) {
                parsed.kinds.push(val.to_owned());
            }
        }
        "contains" => set_unique(&mut parsed.contains, "contains", val)?,
        "session" => set_unique(&mut parsed.session_id, "session", val)?,
        "project" => set_unique(&mut parsed.project, "project", val)?,
        "group" => set_unique(&mut parsed.group, "group", val)?,
        "since" => {
            parse_time_bound(val)?;
            set_unique(&mut parsed.since, "since", val)?;
        }
        "until" => {
            parse_time_bound(val)?;
            set_unique(&mut parsed.until, "until", val)?;
        }
        "sort" => {
            let sort = parse_sort(val)?;
            if let Some(existing) = parsed.sort
                && existing != sort
            {
                return Err("conflicting sort filters".into());
            }
            parsed.sort = Some(sort);
        }
        _ => {}
    }
    Ok(())
}

fn push_phrase(parsed: &mut ParsedQuery, phrase: &str, negated: bool) {
    let tokens: Vec<String> = tokenize_spans(phrase)
        .into_iter()
        .map(|s| s.token)
        .collect();
    if tokens.is_empty() {
        return;
    }
    let matcher = TermMatcher {
        tokens,
        prefix: false,
    };
    if negated {
        parsed.negative.push(matcher);
    } else {
        parsed.positive.push(matcher);
    }
}

fn push_unquoted(parsed: &mut ParsedQuery, word: &str, negated: bool) {
    let spans = tokenize_spans(word);
    if spans.is_empty() {
        return;
    }
    let single_ascii_prefix = spans.len() == 1
        && !spans[0].token.chars().any(is_cjk)
        && spans[0].token.chars().count() >= 2;
    let matcher = TermMatcher {
        tokens: spans.into_iter().map(|s| s.token).collect(),
        prefix: single_ascii_prefix,
    };
    if negated {
        parsed.negative.push(matcher);
    } else {
        parsed.positive.push(matcher);
    }
}

/// Merge explicit `SessionSearchParams` fields with inline filters parsed from `params.query`.
pub fn resolve_search(
    params: &praxis_protocol::protocol::SessionSearchParams,
) -> Result<ResolvedSearch> {
    let limit = params.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err("search limit must be between 1 and 100".into());
    }
    let mut parsed = parse_search_query(&params.query)?;

    // Merge explicit exclude terms as negative matchers.
    for ex in &params.exclude {
        let trimmed = ex.trim();
        if !trimmed.is_empty() {
            push_phrase(&mut parsed, trimmed, true);
        }
    }

    let session_id = merge_opt(
        params.scope.session_id.as_deref(),
        parsed.session_id.as_deref(),
        "session",
    )?;
    let project = merge_opt(
        params.scope.project.as_deref(),
        parsed.project.as_deref(),
        "project",
    )?;
    let group = merge_opt(
        params.scope.group.as_deref(),
        parsed.group.as_deref(),
        "group",
    )?;

    // Merge kinds (union, deduplicated, validated).
    let mut kind_set = BTreeSet::new();
    if let Some(explicit) = &params.kinds {
        for k in explicit {
            validate_kind(k)?;
            kind_set.insert(k.clone());
        }
    }
    for k in &parsed.kinds {
        kind_set.insert(k.clone());
    }
    let kinds = if kind_set.is_empty() {
        None
    } else {
        Some(kind_set.into_iter().collect())
    };

    let since = merge_opt(params.since.as_deref(), parsed.since.as_deref(), "since")?;
    let until = merge_opt(params.until.as_deref(), parsed.until.as_deref(), "until")?;
    let since_ms = since.as_deref().map(parse_time_bound).transpose()?;
    let until_ms = until.as_deref().map(parse_time_bound).transpose()?;
    if let (Some(s), Some(u)) = (since_ms, until_ms)
        && s > u
    {
        return Err("since must not be after until".into());
    }

    let sort = match (params.sort, parsed.sort) {
        (Some(a), Some(b)) if a != b => return Err("conflicting sort filters".into()),
        (Some(a), _) | (_, Some(a)) => a,
        (None, None) => SearchSort::Recent,
    };
    if sort == SearchSort::Relevance && params.before.is_some() {
        return Err("before pagination is only supported with sort=recent".into());
    }

    let workspace = params
        .scope
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let include_bots = params.scope.include_bots.unwrap_or(true);
    let has_any_filter = parsed.contains.is_some()
        || workspace.is_some()
        || params.scope.session_ids.is_some()
        || !include_bots
        || session_id.is_some()
        || project.is_some()
        || group.is_some()
        || kinds.is_some()
        || since_ms.is_some()
        || until_ms.is_some()
        || !parsed.negative.is_empty();
    if parsed.positive.is_empty() && !has_any_filter {
        return Err("search requires a query or filter".into());
    }

    let fts_match = parsed.to_fts_match();
    Ok(ResolvedSearch {
        contains: parsed.contains,
        include_bots,
        session_ids: params.scope.session_ids.clone(),
        workspace: workspace.map(str::to_owned),
        positive: parsed.positive,
        negative: parsed.negative,
        fts_match,
        session_id,
        project,
        group,
        kinds,
        since_ms,
        until_ms,
        sort,
        before: params.before,
        limit,
    })
}

fn merge_opt(explicit: Option<&str>, inline: Option<&str>, name: &str) -> Result<Option<String>> {
    match (
        explicit.map(str::trim).filter(|s| !s.is_empty()),
        inline.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(a), Some(b)) if a != b => Err(format!("conflicting {name} filters").into()),
        (Some(a), _) | (_, Some(a)) => Ok(Some(a.to_owned())),
        (None, None) => Ok(None),
    }
}

/// Extract a UTF-8 safe snippet (~160 chars, ~40 chars lead-in before the first match)
/// and sorted, non-overlapping UTF-8 byte ranges relative to the returned snippet.
pub fn build_snippet_and_ranges(
    body: &str,
    positive: &[TermMatcher],
) -> (String, Vec<(usize, usize)>) {
    snippet_with_literal(body, positive, None)
}

pub fn snippet_with_literal(
    body: &str,
    positive: &[TermMatcher],
    literal: Option<&str>,
) -> (String, Vec<(usize, usize)>) {
    if body.is_empty() {
        return (String::new(), Vec::new());
    }
    let spans = if positive.is_empty() {
        Vec::new()
    } else {
        tokenize_spans(body)
    };
    let mut raw_ranges = Vec::new();
    if let Some(part) = literal {
        raw_ranges.extend(
            body.to_ascii_lowercase()
                .match_indices(&part.to_ascii_lowercase())
                .map(|(i, s)| (i, i + s.len())),
        );
    }
    for term in positive {
        let n = term.tokens.len();
        if n == 0 || spans.len() < n {
            continue;
        }
        for i in 0..=spans.len() - n {
            if let Some(range) = term.matches_slice(&spans[i..]) {
                raw_ranges.push(range);
            }
        }
    }
    raw_ranges.sort_unstable();
    let merged = merge_ranges(raw_ranges);

    // Build char boundary index once.
    let char_starts: Vec<usize> = body.char_indices().map(|(i, _)| i).collect();
    let total_chars = char_starts.len();

    let start_char = if let Some(&(first_byte, _)) = merged.first() {
        let match_char = char_starts
            .binary_search(&first_byte)
            .unwrap_or_else(|idx| idx.saturating_sub(1));
        match_char.saturating_sub(40)
    } else {
        0
    };
    let end_char = (start_char + 160).min(total_chars);
    let win_start = char_starts[start_char];
    let win_end = if end_char < total_chars {
        char_starts[end_char]
    } else {
        body.len()
    };

    let snippet = body[win_start..win_end].to_owned();
    let mut ranges = Vec::new();
    for (s, e) in merged {
        if e <= win_start || s >= win_end {
            continue;
        }
        let rs = floor_char_boundary(&snippet, s.saturating_sub(win_start));
        let re = ceil_char_boundary(&snippet, (e - win_start).min(snippet.len()));
        if rs < re {
            ranges.push((rs, re));
        }
    }
    let ranges = merge_ranges(ranges);
    (snippet, ranges)
}

fn merge_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_unstable();
    let mut out = vec![ranges[0]];
    for (s, e) in ranges.into_iter().skip(1) {
        let last = out.last_mut().unwrap();
        if s <= last.1 {
            last.1 = last.1.max(e);
        } else {
            out.push((s, e));
        }
    }
    out
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// Strip inline filter tokens from `query` while preserving the remaining search text.
/// Used only when the caller must rewrite an inline `session:` filter (e.g. foreground
/// or hosted `resolve_session`) so re-parsing downstream does not conflict.
pub fn strip_inline_session_filter(raw: &str) -> String {
    let mut out = Vec::new();
    let mut pos = 0;
    let bytes = raw.as_bytes();
    while pos < bytes.len() {
        while pos < bytes.len() && raw[pos..].starts_with(char::is_whitespace) {
            pos += raw[pos..].chars().next().unwrap().len_utf8();
        }
        if pos >= bytes.len() {
            break;
        }
        let start = pos;
        if raw[pos..].starts_with("session:") {
            let val_start = pos + "session:".len();
            let (_, next_pos) = if raw[val_start..].starts_with('"') {
                read_quoted(raw, val_start)
            } else {
                read_word(raw, val_start)
            };
            pos = next_pos;
            continue;
        }
        if raw[pos..].starts_with('"') {
            let (_, next_pos) = read_quoted(raw, pos);
            out.push(&raw[start..next_pos]);
            pos = next_pos;
            continue;
        }
        let (_, next_pos) = read_word(raw, pos);
        out.push(&raw[start..next_pos]);
        pos = next_pos;
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_cjk_and_code_identifiers() {
        assert_eq!(tokenize_for_fts("锁"), "锁");
        assert_eq!(tokenize_for_fts("超时"), "超 时");
        assert_eq!(tokenize_for_fts("缓存淘汰"), "缓 存 淘 汰");
        assert_eq!(tokenize_for_fts("build_match"), "build match");
        assert_eq!(
            tokenize_for_fts("SessionSearchParams"),
            "session search params"
        );
        assert_eq!(tokenize_for_fts("rpc::server"), "rpc server");
        assert_eq!(
            tokenize_for_fts("HTTPServer v21 404"),
            "http server v21 404"
        );
        assert_eq!(tokenize_for_fts("REPLY-B"), "reply b");
        assert_eq!(tokenize_for_fts("修复BUG超时"), "修 复 bug 超 时");
    }

    #[test]
    fn parse_query_phrases_exclusions_and_cjk() {
        let q = parse_search_query("缓存淘汰").unwrap();
        assert_eq!(q.to_fts_match().as_deref(), Some("\"缓 存 淘 汰\""));

        let q = parse_search_query("缓存 淘汰").unwrap();
        assert_eq!(q.to_fts_match().as_deref(), Some("\"缓 存\" \"淘 汰\""));

        let q = parse_search_query("\"build match\" -test -\"old api\"").unwrap();
        assert_eq!(
            q.to_fts_match().as_deref(),
            Some("\"build match\" NOT \"test\"* NOT \"old api\"")
        );

        let q = parse_search_query("build_match").unwrap();
        assert_eq!(q.to_fts_match().as_deref(), Some("\"build match\""));

        let q = parse_search_query("b").unwrap();
        assert_eq!(q.to_fts_match().as_deref(), Some("\"b\""));

        let q = parse_search_query("daem").unwrap();
        assert_eq!(q.to_fts_match().as_deref(), Some("\"daem\"*"));
    }

    #[test]
    fn parse_query_filters_and_injection_safety() {
        let q = parse_search_query(
            "timeout kind:error kind:report session:s1 project:\"/a b\" group:g1 since:1h until:10m sort:relevance",
        )
        .unwrap();
        assert_eq!(q.to_fts_match().as_deref(), Some("\"timeout\"*"));
        assert_eq!(q.kinds, vec!["error", "report"]);
        assert_eq!(q.session_id.as_deref(), Some("s1"));
        assert_eq!(q.project.as_deref(), Some("/a b"));
        assert_eq!(q.group.as_deref(), Some("g1"));
        assert_eq!(q.since.as_deref(), Some("1h"));
        assert_eq!(q.until.as_deref(), Some("10m"));
        assert_eq!(q.sort, Some(SearchSort::Relevance));

        // Malicious / weird FTS5 syntax must compile to safely quoted terms.
        for evil in [
            "OR",
            "NEAR(a b)",
            "tokens:foo",
            "\"unbalanced",
            "\"a\" OR \"b\"",
            "foo NOT bar",
        ] {
            let parsed = parse_search_query(evil).unwrap();
            let fts = parsed.to_fts_match().unwrap();
            assert!(!fts.is_empty());
        }

        // Empty / punctuation-only rejected by resolve_search.
        for empty in ["", "   ", "***", "\"\""] {
            let params = praxis_protocol::protocol::SessionSearchParams {
                query: empty.into(),
                ..Default::default()
            };
            assert!(
                resolve_search(&params).is_err(),
                "expected err for {empty:?}"
            );
        }

        // Unknown kind rejected.
        assert!(parse_search_query("kind:bogus").is_err());
    }

    #[test]
    fn snippet_and_ranges_respect_utf8_boundaries() {
        let body = format!("{}你好🚀{}缓存淘汰测试", "前".repeat(60), "中".repeat(5));
        let q = parse_search_query("缓存淘汰 你好").unwrap();
        let (snippet, ranges) = build_snippet_and_ranges(&body, &q.positive);
        assert!(snippet.contains("🚀"));
        assert!(snippet.contains("你好"));
        assert!(snippet.contains("缓存淘汰"));
        assert_eq!(ranges.len(), 2);
        let texts: Vec<&str> = ranges.iter().map(|&(s, e)| &snippet[s..e]).collect();
        assert_eq!(texts, vec!["你好", "缓存淘汰"]);
        for (s, e) in &ranges {
            assert!(s < e && *e <= snippet.len());
            assert!(snippet.is_char_boundary(*s) && snippet.is_char_boundary(*e));
        }
    }

    #[test]
    fn strip_inline_session_preserves_other_tokens() {
        assert_eq!(
            strip_inline_session_filter("hello session:abc-123 \"foo bar\" kind:error"),
            "hello \"foo bar\" kind:error"
        );
        assert_eq!(
            strip_inline_session_filter("session:\"with space\" timeout"),
            "timeout"
        );
    }
}
