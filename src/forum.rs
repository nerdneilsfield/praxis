//! SQLite storage layer for the global multi-agent forum.

use crate::{
    Result,
    history::{PooledConnection, connect, open_state},
    rpc::types::{
        ForumCreatePostParams, ForumCreateReplyParams, ForumGetResult, ForumListParams,
        ForumListResult, ForumPostDetail, ForumPostSummary, ForumReply, ForumUpdatePostParams,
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

fn make_excerpt(body: &str, max_chars: usize) -> String {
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
    if out.chars().count() <= max_chars {
        return out;
    }
    let truncated: String = out.chars().take(max_chars).collect();
    format!("{}…", truncated.trim_end())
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
            },
            body,
        ))
    })?;

    let mut matched = Vec::new();
    for item in rows {
        let (summary, body) = item?;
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
            let hit = summary.title.to_lowercase().contains(needle)
                || body.to_lowercase().contains(needle)
                || summary.author_name.to_lowercase().contains(needle)
                || summary.category.to_lowercase().contains(needle)
                || summary
                    .tags
                    .iter()
                    .any(|t| t.to_lowercase().contains(needle));
            if !hit {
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
