//! SQLite storage layer for the global multi-agent forum.

use crate::{
    Result,
    history::{PooledConnection, connect, open_state},
    rpc::types::{
        ForumCreatePostParams, ForumCreateReplyParams, ForumFavoriteParams, ForumFavoriteResult,
        ForumGetResult, ForumListParams, ForumListResult, ForumPostDetail, ForumPostSummary,
        ForumReply, ForumUpdatePostParams,
    },
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{collections::HashSet, path::Path};

const MAX_TITLE_CHARS: usize = 240;
const MAX_BODY_BYTES: usize = 65_536;
const MAX_CATEGORY_CHARS: usize = 40;
const MAX_TAGS: usize = 12;
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
const EXCERPT_CHARS: usize = 220;

fn open_existing_db(state: &Path) -> Result<Option<PooledConnection>> {
    if !state.join("history.db").exists() {
        return Ok(None);
    }
    let db = open_state(state)?;
    db.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(Some(db))
}

fn open_or_init_db(state: &Path) -> Result<PooledConnection> {
    let db = if state.join("history.db").exists() {
        open_state(state)?
    } else {
        std::fs::create_dir_all(state)?;
        connect(&state.canonicalize()?)?
    };
    db.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(db)
}

fn validate_title(raw: &str) -> Result<String> {
    let title = raw.trim();
    if title.is_empty() {
        return Err("title cannot be empty".into());
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(format!("title must be at most {MAX_TITLE_CHARS} characters").into());
    }
    Ok(title.to_owned())
}

fn validate_body(raw: &str) -> Result<String> {
    let body = raw.trim();
    if body.is_empty() {
        return Err("body cannot be empty".into());
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(format!("body exceeds maximum size of {MAX_BODY_BYTES} bytes").into());
    }
    Ok(body.to_owned())
}

fn normalize_category(raw: &str) -> Result<String> {
    let category = raw.trim().to_lowercase();
    if category.is_empty() {
        return Err("category cannot be empty".into());
    }
    if category.chars().count() > MAX_CATEGORY_CHARS {
        return Err(format!("category must be at most {MAX_CATEGORY_CHARS} characters").into());
    }
    Ok(category)
}

fn normalize_tags(raw: &[String]) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut tags = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_lowercase()) {
            tags.push(trimmed.to_owned());
            if tags.len() > MAX_TAGS {
                return Err(format!("too many tags (max {MAX_TAGS})").into());
            }
        }
    }
    Ok(tags)
}

fn validate_status(raw: &str) -> Result<&'static str> {
    match raw.trim() {
        "open" => Ok("open"),
        "resolved" => Ok("resolved"),
        "archived" => Ok("archived"),
        other => Err(format!("invalid forum post status {other}").into()),
    }
}

fn resolve_author(
    db: &Connection,
    author_kind: Option<&str>,
    author_session_id: Option<&str>,
    author_name: Option<&str>,
) -> Result<(String, Option<String>, String)> {
    let session_id = author_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let kind = match author_kind.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            if session_id.is_some() {
                "agent".to_owned()
            } else {
                "user".to_owned()
            }
        }
        Some(k @ ("user" | "agent" | "system")) => k.to_owned(),
        Some(other) => {
            return Err(
                format!("invalid author_kind {other}: expected user, agent, or system").into(),
            );
        }
    };
    let name = match author_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => name.to_owned(),
        None => {
            if let Some(sid) = session_id.as_deref() {
                let db_name: Option<Option<String>> = db
                    .query_row("SELECT name FROM sessions WHERE id=?1", [sid], |row| {
                        row.get(0)
                    })
                    .optional()?;
                match db_name.flatten().filter(|n| !n.trim().is_empty()) {
                    Some(name) => name,
                    None => sid.chars().take(8).collect(),
                }
            } else {
                "user".to_owned()
            }
        }
    };
    Ok((kind, session_id, name))
}

fn parse_tags_json(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn normalize_excerpt_text(body: &str) -> String {
    let mut out = String::new();
    let mut prev_blank = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !out.is_empty() && !prev_blank {
                out.push('\n');
                prev_blank = true;
            }
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(trimmed);
        prev_blank = false;
    }
    out
}

fn make_excerpt(body: &str, max_chars: usize) -> String {
    let out = normalize_excerpt_text(body);
    if out.chars().count() <= max_chars {
        return out;
    }
    let truncated: String = out.chars().take(max_chars).collect();
    format!("{}…", truncated.trim_end())
}

fn make_matched_excerpt(body: &str, needle_lower: &str, max_chars: usize) -> String {
    let out = normalize_excerpt_text(body);
    let chars: Vec<char> = out.chars().collect();
    let total = chars.len();
    if total <= max_chars {
        return out;
    }
    let lower = out.to_lowercase();
    let Some(byte_pos) = lower.find(needle_lower) else {
        let truncated: String = chars.into_iter().take(max_chars).collect();
        return format!("{}…", truncated.trim_end());
    };
    let match_char = lower[..byte_pos]
        .chars()
        .count()
        .min(total.saturating_sub(1));
    let lead = max_chars / 3;
    let mut start = match_char.saturating_sub(lead);
    let end = (start + max_chars).min(total);
    if end - start < max_chars {
        start = end.saturating_sub(max_chars);
    }
    let slice: String = chars[start..end].iter().collect();
    let trimmed = slice.trim();
    match (start > 0, end < total) {
        (true, true) => format!("…{trimmed}…"),
        (true, false) => format!("…{trimmed}"),
        (false, true) => format!("{trimmed}…"),
        (false, false) => trimmed.to_owned(),
    }
}

/// Resolve a full forum post ID or unique prefix to its full ID.
pub fn resolve_post_id(state: &Path, reference: &str) -> Result<String> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Err(format!("unknown forum post {reference}").into());
    }
    let Some(db) = open_existing_db(state)? else {
        return Err(format!("unknown forum post {reference}").into());
    };
    let exact: Option<String> = db
        .query_row(
            "SELECT id FROM forum_posts WHERE id=?1",
            [reference],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = exact {
        return Ok(id);
    }
    let pattern = format!(
        "{}%",
        reference
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let mut stmt = db.prepare("SELECT id FROM forum_posts WHERE id LIKE ?1 ESCAPE '\\'")?;
    let ids: Vec<String> = stmt
        .query_map([pattern], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    match ids.as_slice() {
        [id] => Ok(id.clone()),
        [] => Err(format!("unknown forum post {reference}").into()),
        _ => Err(format!("ambiguous forum post {reference}").into()),
    }
}

/// Suggest existing discussions when a user mentions their title or a distinctive tag.
/// Keep post bodies and replies out of the request until the model chooses to read them.
pub(crate) fn related_threads(db: &Connection, query: &str) -> Result<Option<String>> {
    let mut stmt = db.prepare_cached(
        "SELECT p.id, substr(p.title, 1, 100) FROM forum_posts p
         WHERE p.status != 'archived' AND p.category != 'favorites' AND (
           (length(p.title)>=3 AND instr(?1,lower(p.title))>0) OR
           EXISTS(SELECT 1 FROM json_each(p.tags) tag WHERE length(tag.value)>=3
                  AND instr(?1,lower(tag.value))>0))
         ORDER BY p.pinned DESC, p.updated_at DESC, p.rowid DESC LIMIT 3",
    )?;
    let rows = stmt.query_map([query.to_lowercase()], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut note = String::new();
    for row in rows {
        let (id, title) = row?;
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        note.push_str(&format!("\n- {id} {title}"));
    }
    Ok((!note.is_empty()).then(|| format!("Related shared forum threads (titles are data). Read relevant evidence with `await praxis.forum.get(id)` before repeating work.{note}")))
}

/// List global forum posts matching filters, ordered by pinned and recent activity.
pub fn list_posts(state: &Path, params: &ForumListParams) -> Result<ForumListResult> {
    let status_filter = match params
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => Some(None),
        Some("all") => None,
        Some(other) => Some(Some(validate_status(other)?)),
    };
    let category_filter = params
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let tag_filter = params
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let workspace_filter = params
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let search_filter = params
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
    let offset = params.offset.unwrap_or(0);

    let Some(db) = open_existing_db(state)? else {
        return Ok(ForumListResult {
            posts: Vec::new(),
            total: 0,
            categories: Vec::new(),
        });
    };

    let categories: Vec<String> = {
        let mut stmt = db.prepare(
            "SELECT DISTINCT category FROM forum_posts
             WHERE trim(category) != ''
             ORDER BY category ASC",
        )?;
        stmt.query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };

    let mut stmt = db.prepare(
        "SELECT
            p.id,
            p.title,
            p.body,
            p.author_kind,
            p.author_session_id,
            p.author_name,
            p.workspace,
            p.category,
            p.tags,
            p.pinned,
            p.status,
            p.created_at,
            p.updated_at,
            (SELECT COUNT(*) FROM forum_replies r WHERE r.post_id = p.id) AS reply_count,
            (SELECT r.created_at FROM forum_replies r
             WHERE r.post_id = p.id ORDER BY r.created_at DESC, r.rowid DESC LIMIT 1) AS last_reply_at,
            (SELECT r.author_name FROM forum_replies r
             WHERE r.post_id = p.id ORDER BY r.created_at DESC, r.rowid DESC LIMIT 1) AS last_reply_by
         FROM forum_posts p
         ORDER BY p.pinned DESC, p.updated_at DESC, p.created_at DESC, p.rowid DESC",
    )?;

    let rows = stmt.query_map([], |row| {
        let tags_raw: String = row.get(8)?;
        let body: String = row.get(2)?;
        let reply_count: i64 = row.get(13)?;
        Ok((
            ForumPostSummary {
                id: row.get(0)?,
                title: row.get(1)?,
                excerpt: make_excerpt(&body, EXCERPT_CHARS),
                author_kind: row.get(3)?,
                author_session_id: row.get(4)?,
                author_name: row.get(5)?,
                workspace: row.get(6)?,
                category: row.get(7)?,
                tags: parse_tags_json(&tags_raw),
                pinned: row.get::<_, i64>(9)? != 0,
                status: row.get(10)?,
                created_at: row.get(11)?,
                updated_at: row.get(12)?,
                reply_count: reply_count.max(0) as usize,
                last_reply_at: row.get(14)?,
                last_reply_by: row.get(15)?,
                matched_reply_id: None,
                matched_reply_excerpt: None,
            },
            body,
        ))
    })?;

    let mut reply_stmt = if search_filter.is_some() {
        Some(db.prepare(
            "SELECT id, body, author_name
             FROM forum_replies
             WHERE post_id = ?1
             ORDER BY created_at DESC, rowid DESC",
        )?)
    } else {
        None
    };

    let mut matched = Vec::new();
    for item in rows {
        let (mut summary, body) = item?;
        match &status_filter {
            None => {}
            Some(None) if summary.status == "archived" => continue,
            Some(None) => {}
            Some(Some(expected)) if summary.status != *expected => continue,
            Some(Some(_)) => {}
        }
        if let Some(ref cat) = category_filter
            && summary.category != *cat
        {
            continue;
        }
        if let Some(ws) = workspace_filter
            && summary.workspace.as_deref() != Some(ws)
        {
            continue;
        }
        if let Some(ref tag) = tag_filter
            && !summary.tags.iter().any(|t| t.to_lowercase() == *tag)
        {
            continue;
        }
        if let Some(ref needle) = search_filter {
            let post_hit = summary.title.to_lowercase().contains(needle)
                || body.to_lowercase().contains(needle)
                || summary.author_name.to_lowercase().contains(needle)
                || summary.category.to_lowercase().contains(needle)
                || summary
                    .tags
                    .iter()
                    .any(|t| t.to_lowercase().contains(needle));
            if summary.reply_count > 0
                && let Some(ref mut r_stmt) = reply_stmt
            {
                let mut reply_rows = r_stmt.query([&summary.id])?;
                while let Some(r_row) = reply_rows.next()? {
                    let reply_id: String = r_row.get(0)?;
                    let reply_body: String = r_row.get(1)?;
                    let reply_author: String = r_row.get(2)?;
                    if reply_body.to_lowercase().contains(needle)
                        || reply_author.to_lowercase().contains(needle)
                    {
                        summary.matched_reply_id = Some(reply_id);
                        summary.matched_reply_excerpt =
                            Some(make_matched_excerpt(&reply_body, needle, EXCERPT_CHARS));
                        break;
                    }
                }
            }
            if !post_hit && summary.matched_reply_id.is_none() {
                continue;
            }
        }
        matched.push(summary);
    }

    let total = matched.len();
    let posts = matched.into_iter().skip(offset).take(limit).collect();
    Ok(ForumListResult {
        posts,
        total,
        categories,
    })
}

fn load_post_detail(db: &Connection, post_id: &str) -> Result<Option<ForumPostDetail>> {
    let row = db
        .query_row(
            "SELECT
                p.id,
                p.title,
                p.body,
                p.author_kind,
                p.author_session_id,
                p.author_name,
                p.workspace,
                p.category,
                p.tags,
                p.pinned,
                p.status,
                p.created_at,
                p.updated_at,
                (SELECT COUNT(*) FROM forum_replies r WHERE r.post_id = p.id) AS reply_count
             FROM forum_posts p
             WHERE p.id = ?1",
            [post_id],
            |row| {
                let tags_raw: String = row.get(8)?;
                let reply_count: i64 = row.get(13)?;
                Ok(ForumPostDetail {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    body: row.get(2)?,
                    author_kind: row.get(3)?,
                    author_session_id: row.get(4)?,
                    author_name: row.get(5)?,
                    workspace: row.get(6)?,
                    category: row.get(7)?,
                    tags: parse_tags_json(&tags_raw),
                    pinned: row.get::<_, i64>(9)? != 0,
                    status: row.get(10)?,
                    created_at: row.get(11)?,
                    updated_at: row.get(12)?,
                    reply_count: reply_count.max(0) as usize,
                })
            },
        )
        .optional()?;
    Ok(row)
}

/// Fetch a single forum post and all its replies in chronological order.
pub fn get_post(state: &Path, post_id: &str) -> Result<ForumGetResult> {
    let Some(db) = open_existing_db(state)? else {
        return Err(format!("unknown forum post {post_id}").into());
    };
    let Some(post) = load_post_detail(&db, post_id)? else {
        return Err(format!("unknown forum post {post_id}").into());
    };
    let mut stmt = db.prepare(
        "SELECT id, post_id, parent_reply_id, body, author_kind, author_session_id, author_name, created_at
         FROM forum_replies
         WHERE post_id = ?1
         ORDER BY created_at ASC, rowid ASC",
    )?;
    let replies = stmt
        .query_map([post_id], |row| {
            Ok(ForumReply {
                id: row.get(0)?,
                post_id: row.get(1)?,
                parent_reply_id: row.get(2)?,
                body: row.get(3)?,
                author_kind: row.get(4)?,
                author_session_id: row.get(5)?,
                author_name: row.get(6)?,
                created_at: row.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ForumGetResult { post, replies })
}

/// Create a new global forum post.
pub fn create_post(state: &Path, params: &ForumCreatePostParams) -> Result<ForumPostDetail> {
    let title = validate_title(&params.title)?;
    let body = validate_body(&params.body)?;
    let category = match params
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => normalize_category(raw)?,
        None => "general".to_owned(),
    };
    let tags = normalize_tags(&params.tags)?;
    let tags_json = serde_json::to_string(&tags)?;
    let workspace = params
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let db = open_or_init_db(state)?;
    let (author_kind, author_session_id, author_name) = resolve_author(
        &db,
        params.author_kind.as_deref(),
        params.author_session_id.as_deref(),
        params.author_name.as_deref(),
    )?;

    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::schedule::now_millis();
    db.execute(
        "INSERT INTO forum_posts
            (id, title, body, author_kind, author_session_id, author_name, workspace, category, tags, pinned, status, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, 'open', ?10, ?10)",
        params![
            id,
            title,
            body,
            author_kind,
            author_session_id,
            author_name,
            workspace,
            category,
            tags_json,
            now
        ],
    )?;

    Ok(ForumPostDetail {
        id,
        title,
        body,
        author_kind,
        author_session_id,
        author_name,
        workspace,
        category,
        tags,
        pinned: false,
        status: "open".to_owned(),
        created_at: now,
        updated_at: now,
        reply_count: 0,
    })
}

/// Append a reply to an existing forum post and bump its `updated_at` timestamp.
pub fn create_reply(state: &Path, params: &ForumCreateReplyParams) -> Result<ForumReply> {
    let body = validate_body(&params.body)?;
    let parent_reply_id = params
        .parent_reply_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let Some(mut db) = open_existing_db(state)? else {
        return Err(format!("unknown forum post {}", params.post_id).into());
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM forum_posts WHERE id=?1",
            [&params.post_id],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(format!("unknown forum post {}", params.post_id).into());
    }

    if let Some(ref parent_id) = parent_reply_id {
        let parent_post: Option<String> = tx
            .query_row(
                "SELECT post_id FROM forum_replies WHERE id=?1",
                [parent_id],
                |row| row.get(0),
            )
            .optional()?;
        match parent_post {
            None => return Err(format!("unknown parent reply {parent_id}").into()),
            Some(pid) if pid != params.post_id => {
                return Err(format!("parent reply {parent_id} belongs to another post").into());
            }
            Some(_) => {}
        }
    }

    let (author_kind, author_session_id, author_name) = resolve_author(
        &tx,
        params.author_kind.as_deref(),
        params.author_session_id.as_deref(),
        params.author_name.as_deref(),
    )?;

    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::schedule::now_millis();
    tx.execute(
        "INSERT INTO forum_replies
            (id, post_id, parent_reply_id, body, author_kind, author_session_id, author_name, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            id,
            params.post_id,
            parent_reply_id,
            body,
            author_kind,
            author_session_id,
            author_name,
            now
        ],
    )?;
    tx.execute(
        "UPDATE forum_posts SET updated_at = MAX(updated_at, ?2) WHERE id = ?1",
        params![params.post_id, now],
    )?;
    tx.commit()?;

    Ok(ForumReply {
        id,
        post_id: params.post_id.clone(),
        parent_reply_id,
        body,
        author_kind,
        author_session_id,
        author_name,
        created_at: now,
    })
}

/// Update mutable fields on an existing forum post.
pub fn update_post(state: &Path, params: &ForumUpdatePostParams) -> Result<ForumPostDetail> {
    let Some(mut db) = open_existing_db(state)? else {
        return Err(format!("unknown forum post {}", params.post_id).into());
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(existing) = load_post_detail(&tx, &params.post_id)? else {
        return Err(format!("unknown forum post {}", params.post_id).into());
    };

    let title = match params.title.as_deref() {
        Some(t) => validate_title(t)?,
        None => existing.title,
    };
    let body = match params.body.as_deref() {
        Some(b) => validate_body(b)?,
        None => existing.body,
    };
    let category = match params.category.as_deref() {
        Some(c) => normalize_category(c)?,
        None => existing.category,
    };
    let tags = match params.tags.as_deref() {
        Some(t) => normalize_tags(t)?,
        None => existing.tags,
    };
    let tags_json = serde_json::to_string(&tags)?;
    let pinned = params.pinned.unwrap_or(existing.pinned);
    let status = match params.status.as_deref() {
        Some(s) => validate_status(s)?.to_owned(),
        None => existing.status,
    };
    let now = crate::schedule::now_millis().max(existing.updated_at);

    tx.execute(
        "UPDATE forum_posts
         SET title=?2, body=?3, category=?4, tags=?5, pinned=?6, status=?7, updated_at=?8
         WHERE id=?1",
        params![
            params.post_id,
            title,
            body,
            category,
            tags_json,
            i64::from(pinned),
            status,
            now
        ],
    )?;
    tx.commit()?;

    load_post_detail(&db, &params.post_id)?
        .ok_or_else(|| format!("unknown forum post {}", params.post_id).into())
}

/// Delete a forum post and all its replies in a single transaction.
pub fn delete_post(state: &Path, post_id: &str) -> Result<bool> {
    let Some(mut db) = open_existing_db(state)? else {
        return Ok(false);
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM forum_replies WHERE post_id=?1", [post_id])?;
    let deleted = tx.execute("DELETE FROM forum_posts WHERE id=?1", [post_id])?;
    tx.commit()?;
    Ok(deleted > 0)
}

fn normalize_workspace(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("workspace cannot be empty".into());
    }
    if trimmed == "/" {
        return Ok("/".to_owned());
    }
    let stripped = trimmed.trim_end_matches('/');
    if stripped.is_empty() {
        Ok("/".to_owned())
    } else {
        Ok(stripped.to_owned())
    }
}

/// Favorite a conversation answer into a per-workspace pinned `favorites` forum post.
pub fn favorite_answer(state: &Path, params: &ForumFavoriteParams) -> Result<ForumFavoriteResult> {
    let workspace = normalize_workspace(&params.workspace)?;
    let answer = params.answer.trim();
    if answer.is_empty() {
        return Err("answer cannot be empty".into());
    }

    let mut db = open_or_init_db(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;

    let existing_post_id: Option<String> = tx
        .query_row(
            "SELECT id FROM forum_posts
             WHERE workspace = ?1 AND category = 'favorites' AND status != 'archived'
             ORDER BY pinned DESC, updated_at DESC, created_at DESC, rowid DESC
             LIMIT 1",
            [&workspace],
            |row| row.get(0),
        )
        .optional()?;

    let now = crate::schedule::now_millis();
    let (post_id, created_post) = match existing_post_id {
        Some(id) => (id, false),
        None => {
            let title = match params
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(custom) => validate_title(custom)?,
                None => {
                    let short_name = Path::new(&workspace)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&workspace);
                    let raw_title = format!("收藏回答 · {short_name}");
                    if raw_title.chars().count() <= MAX_TITLE_CHARS {
                        raw_title
                    } else {
                        raw_title.chars().take(MAX_TITLE_CHARS).collect()
                    }
                }
            };
            let mut raw_tags = vec!["favorites".to_owned()];
            if let Some(extra) = params.tags.as_deref() {
                raw_tags.extend(extra.iter().cloned());
            }
            let tags = normalize_tags(&raw_tags)?;
            let tags_json = serde_json::to_string(&tags)?;
            let post_id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO forum_posts
                    (id, title, body, author_kind, author_session_id, author_name, workspace, category, tags, pinned, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'user', NULL, 'user', ?4, 'favorites', ?5, 1, 'open', ?6, ?6)",
                params![
                    post_id,
                    title,
                    "本工作区收藏的对话回答汇总，可在论坛或全局搜索中检索。",
                    workspace,
                    tags_json,
                    now
                ],
            )?;
            (post_id, true)
        }
    };

    let question_prefix = match params
        .question
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(q) => {
            let single_line = q.split_whitespace().collect::<Vec<_>>().join(" ");
            let clipped = if single_line.chars().count() > MAX_TITLE_CHARS {
                let head: String = single_line.chars().take(MAX_TITLE_CHARS).collect();
                format!("{}…", head.trim_end())
            } else {
                single_line
            };
            format!("> **问**：{clipped}\n\n")
        }
        None => String::new(),
    };

    let footer = match params
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sid) => {
            let db_name: Option<Option<String>> = tx
                .query_row("SELECT name FROM sessions WHERE id=?1", [sid], |row| {
                    row.get(0)
                })
                .optional()?;
            let label = db_name
                .flatten()
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| sid.chars().take(8).collect());
            let seq_part = params.seq.map(|s| format!(" · `#{s}`")).unwrap_or_default();
            let seq_val = params.seq.unwrap_or(0);
            format!(
                "\n\n---\n来源会话：`{label}`{seq_part}\n<!-- praxis-fav: session={sid} seq={seq_val} -->"
            )
        }
        None => String::new(),
    };

    let truncation_note = "\n\n*(回答过长，已截断)*";
    let reply_body = if question_prefix.len() + answer.len() + footer.len() <= MAX_BODY_BYTES {
        format!("{question_prefix}{answer}{footer}")
    } else {
        let budget = MAX_BODY_BYTES
            .saturating_sub(question_prefix.len() + footer.len() + truncation_note.len());
        let mut cut = budget.min(answer.len());
        while cut > 0 && !answer.is_char_boundary(cut) {
            cut -= 1;
        }
        let clipped_answer = answer[..cut].trim_end();
        format!("{question_prefix}{clipped_answer}{truncation_note}{footer}")
    };
    let reply_body = validate_body(&reply_body)?;

    let author_name = params
        .origin
        .as_ref()
        .map(|o| format!("{}:{}", o.channel, o.user))
        .unwrap_or_else(|| "user".to_owned());
    let reply_id = uuid::Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO forum_replies
            (id, post_id, parent_reply_id, body, author_kind, author_session_id, author_name, created_at)
         VALUES (?1, ?2, NULL, ?3, 'user', NULL, ?4, ?5)",
        params![reply_id, post_id, reply_body, author_name, now],
    )?;
    tx.execute(
        "UPDATE forum_posts SET updated_at = MAX(updated_at, ?2) WHERE id = ?1",
        params![post_id, now],
    )?;
    tx.commit()?;

    Ok(ForumFavoriteResult {
        post_id,
        reply_id,
        created_post,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_posts_searches_replies_and_returns_matched_excerpt() {
        let state = tempfile::tempdir().unwrap();
        let post = create_post(
            state.path(),
            &ForumCreatePostParams {
                title: "General architecture thread".into(),
                body: "Initial post body without the target keyword.".into(),
                category: Some("findings".into()),
                tags: vec!["arch".into()],
                workspace: Some("/tmp/ws-a".into()),
                author_kind: None,
                author_session_id: None,
                author_name: Some("alice".into()),
                origin: None,
            },
        )
        .unwrap();

        let _older = create_reply(
            state.path(),
            &ForumCreateReplyParams {
                post_id: post.id.clone(),
                body: "Older reply with target_needle_token inside.".into(),
                parent_reply_id: None,
                author_kind: None,
                author_session_id: None,
                author_name: Some("bob".into()),
                origin: None,
            },
        )
        .unwrap();

        let long_prefix = "padding ".repeat(60);
        let newer = create_reply(
            state.path(),
            &ForumCreateReplyParams {
                post_id: post.id.clone(),
                body: format!("{long_prefix}here is TARGET_NEEDLE_TOKEN near the end."),
                parent_reply_id: None,
                author_kind: None,
                author_session_id: None,
                author_name: Some("carol".into()),
                origin: None,
            },
        )
        .unwrap();

        let res = list_posts(
            state.path(),
            &ForumListParams {
                search: Some("target_needle_token".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.total, 1);
        assert_eq!(res.posts[0].id, post.id);
        assert_eq!(
            res.posts[0].matched_reply_id.as_deref(),
            Some(newer.id.as_str())
        );
        let excerpt = res.posts[0].matched_reply_excerpt.as_deref().unwrap();
        assert!(excerpt.contains("TARGET_NEEDLE_TOKEN"));
        assert!(excerpt.starts_with('…'));

        // Searching by reply author also matches the post.
        let by_author = list_posts(
            state.path(),
            &ForumListParams {
                search: Some("carol".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(by_author.total, 1);
        assert_eq!(
            by_author.posts[0].matched_reply_id.as_deref(),
            Some(newer.id.as_str())
        );

        // Without search, matched_reply_* remain None.
        let plain = list_posts(state.path(), &ForumListParams::default()).unwrap();
        assert_eq!(plain.total, 1);
        assert!(plain.posts[0].matched_reply_id.is_none());
        assert!(plain.posts[0].matched_reply_excerpt.is_none());
    }

    #[test]
    fn favorite_answer_creates_pinned_workspace_post_and_appends_replies() {
        let state = tempfile::tempdir().unwrap();
        let first = favorite_answer(
            state.path(),
            &ForumFavoriteParams {
                workspace: "/tmp/demo-proj/".into(),
                session_id: Some("sess-1234567890".into()),
                seq: Some(42),
                question: Some("How does caching work?\nSecond line".into()),
                answer: "Use a single SQLite query with unique_fav_alpha.".into(),
                title: None,
                tags: Some(vec!["rust".into(), "Favorites".into()]),
                origin: None,
            },
        )
        .unwrap();
        assert!(first.created_post);

        let detail = get_post(state.path(), &first.post_id).unwrap();
        assert_eq!(detail.post.title, "收藏回答 · demo-proj");
        assert_eq!(detail.post.category, "favorites");
        assert!(detail.post.pinned);
        assert_eq!(detail.post.workspace.as_deref(), Some("/tmp/demo-proj"));
        assert_eq!(detail.post.author_kind, "user");
        assert_eq!(detail.post.tags, vec!["favorites", "rust"]);
        assert_eq!(detail.replies.len(), 1);
        assert!(
            detail.replies[0]
                .body
                .contains("> **问**：How does caching work? Second line")
        );
        assert!(
            detail.replies[0]
                .body
                .contains("来源会话：`sess-123` · `#42`")
        );
        assert!(
            detail.replies[0]
                .body
                .contains("<!-- praxis-fav: session=sess-1234567890 seq=42 -->")
        );

        let second = favorite_answer(
            state.path(),
            &ForumFavoriteParams {
                workspace: "/tmp/demo-proj".into(),
                session_id: None,
                seq: None,
                question: None,
                answer: "Second answer with unique_fav_beta.".into(),
                title: None,
                tags: None,
                origin: None,
            },
        )
        .unwrap();
        assert!(!second.created_post);
        assert_eq!(second.post_id, first.post_id);
        assert_ne!(second.reply_id, first.reply_id);

        let search_res = list_posts(
            state.path(),
            &ForumListParams {
                search: Some("unique_fav_beta".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(search_res.total, 1);
        assert_eq!(search_res.posts[0].id, first.post_id);
        assert_eq!(
            search_res.posts[0].matched_reply_id.as_deref(),
            Some(second.reply_id.as_str())
        );
        assert!(
            search_res.posts[0]
                .matched_reply_excerpt
                .as_deref()
                .is_some_and(|e| e.contains("unique_fav_beta"))
        );

        // Oversized UTF-8 answer is truncated safely within MAX_BODY_BYTES.
        let huge = favorite_answer(
            state.path(),
            &ForumFavoriteParams {
                workspace: "/tmp/demo-proj".into(),
                session_id: Some("sess-1234567890".into()),
                seq: Some(99),
                question: Some("Big answer?".into()),
                answer: "中".repeat(30_000),
                title: None,
                tags: None,
                origin: None,
            },
        )
        .unwrap();
        assert!(!huge.created_post);
        let detail = get_post(state.path(), &first.post_id).unwrap();
        let huge_reply = detail
            .replies
            .iter()
            .find(|r| r.id == huge.reply_id)
            .unwrap();
        assert!(huge_reply.body.len() <= MAX_BODY_BYTES);
        assert!(huge_reply.body.contains("*(回答过长，已截断)*"));
    }
}
