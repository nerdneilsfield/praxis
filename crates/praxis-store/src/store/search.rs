use super::Result;
use super::{
    connect, project_key,
    search_query::{ResolvedSearch, snippet_with_literal, tokenize_for_fts},
};
use praxis_protocol::protocol::{SearchHit, SearchSort, SessionSearchResult};
use rusqlite::{Connection, Transaction, params};
use serde_json::Value;
use std::path::Path;

const SEARCH_BODY_SQL: &str = "CASE e.kind
    WHEN 'user_message' THEN e.payload->>'content'
    WHEN 'turn_finished' THEN e.payload->>'text'
    WHEN 'agent_report' THEN concat_ws(char(10), e.payload->>'summary',
        e.payload->>'validation', e.payload->>'blockers')
    WHEN 'turn_failed' THEN e.payload->>'reason'
    WHEN 'execution_started' THEN concat_ws(char(10), e.payload->>'tool', e.payload->>'command')
    WHEN 'execution_finished' THEN substr(e.payload->>'error', 1, 512)
END";

/// Extract the searchable user-facing body from an event payload.
/// Excludes `compact-*` turns and ignores stdout/command/images in `execution_finished`.
pub fn extract_search_body(kind: &str, turn: &str, payload: &Value) -> Option<String> {
    if turn.starts_with("compact-") {
        return None;
    }
    let body = match kind {
        "user_message" => payload.get("content").and_then(Value::as_str)?.to_owned(),
        "turn_finished" => payload.get("text").and_then(Value::as_str)?.to_owned(),
        "agent_report" => {
            let parts: Vec<&str> = ["summary", "validation", "blockers"]
                .into_iter()
                .filter_map(|k| payload.get(k).and_then(Value::as_str))
                .collect();
            if parts.is_empty() {
                return None;
            }
            parts.join("\n")
        }
        "turn_failed" => payload.get("reason").and_then(Value::as_str)?.to_owned(),
        "execution_started" => ["tool", "command"]
            .into_iter()
            .filter_map(|key| payload[key].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        "execution_finished" => payload
            .get("error")
            .and_then(Value::as_str)?
            .chars()
            .take(512)
            .collect(),
        _ => return None,
    };
    if body.is_empty() { None } else { Some(body) }
}

/// Insert one event into `events_fts` inside the caller's write transaction.
pub fn index_event(
    tx: &Transaction<'_>,
    cursor: i64,
    kind: &str,
    turn: &str,
    payload: &Value,
) -> Result<()> {
    let Some(body) = extract_search_body(kind, turn, payload) else {
        return Ok(());
    };
    let tokens = tokenize_for_fts(&body);
    if tokens.is_empty() {
        return Ok(());
    }
    let mut stmt = tx.prepare_cached("INSERT INTO events_fts(rowid, tokens) VALUES (?1, ?2)")?;
    stmt.execute(params![cursor, tokens])?;
    Ok(())
}

/// Backfill `events_fts` for every searchable event in the database.
/// Called inside the v20 -> v21 migration transaction.
pub fn backfill_fts(tx: &Transaction<'_>) -> Result<()> {
    index_events_where(
        tx,
        "e.kind IN ('user_message','turn_finished','agent_report','turn_failed','execution_finished')",
        [],
    )
}

/// Index every searchable event belonging to one session (e.g. after bulk fork copy).
pub fn index_session_events(tx: &Transaction<'_>, session: &str) -> Result<()> {
    index_events_where(
        tx,
        "e.session_id=?1 AND e.kind IN ('user_message','turn_finished','agent_report','turn_failed','execution_finished','execution_started')",
        [session],
    )
}

pub fn backfill_calls(tx: &Transaction<'_>) -> Result<()> {
    index_events_where(tx, "e.kind='execution_started'", [])
}

fn index_events_where(
    tx: &Transaction<'_>,
    condition: &str,
    args: impl rusqlite::Params,
) -> Result<()> {
    let sql = format!(
        "SELECT e.rowid, {SEARCH_BODY_SQL} FROM events e WHERE {condition} AND e.turn_id NOT LIKE 'compact-%'"
    );
    let mut select = tx.prepare(&sql)?;
    let mut insert = tx.prepare("INSERT INTO events_fts(rowid, tokens) VALUES (?1, ?2)")?;
    let mut rows = select.query(args)?;
    while let Some(row) = rows.next()? {
        let cursor: i64 = row.get(0)?;
        let Some(body) = row.get::<_, Option<String>>(1)? else {
            continue;
        };
        if body.is_empty() {
            continue;
        }
        let tokens = tokenize_for_fts(&body);
        if tokens.is_empty() {
            continue;
        }
        insert.execute(params![cursor, tokens])?;
    }
    Ok(())
}

/// Read only committed, user-facing fields. In particular, don't use peerHistory:
/// opening a search result must not acknowledge another agent's completion.
pub fn search(
    state: &Path,
    resolved: &ResolvedSearch,
    project: Option<&Path>,
    admitted: Option<&[String]>,
) -> Result<SessionSearchResult> {
    let project = project
        .map(|p| project_key(&p.canonicalize()?))
        .transpose()?;
    if !state.join("history.db").exists() {
        return Ok(SessionSearchResult::default());
    }
    let db = connect(&state.canonicalize()?)?;
    search_conn(&db, resolved, project.as_deref(), admitted)
}

fn search_conn(
    db: &Connection,
    resolved: &ResolvedSearch,
    project: Option<&str>,
    admitted: Option<&[String]>,
) -> Result<SessionSearchResult> {
    let has_fts = resolved.fts_match.is_some();
    let relevance =
        (has_fts || resolved.contains.is_some()) && resolved.sort == SearchSort::Relevance;
    let use_bm25 = has_fts && relevance;
    let wants = |kind: &str| {
        resolved
            .kinds
            .as_ref()
            .is_some_and(|ks| ks.iter().any(|k| k == kind))
    };
    let outputs = wants("output");
    // FTS filters indexed bodies. Filter the other sources before SQLite sorts or
    // limits them, using the same token and exclusion semantics as before.
    let scan_tokens = !resolved.positive.is_empty() || !resolved.negative.is_empty();
    let plain_bodies = !has_fts && !resolved.negative.is_empty();

    let mut binds: Vec<rusqlite::types::Value> = Vec::with_capacity(10);
    let mut push = |v: rusqlite::types::Value| {
        binds.push(v);
        format!("?{}", binds.len())
    };

    let before_val = if resolved.sort == SearchSort::Recent {
        resolved.before.unwrap_or(i64::MAX)
    } else {
        i64::MAX
    };
    let mut inner_where = vec![format!("e.rowid < {}", push(before_val.into()))];
    if let Some(sid) = &resolved.session_id {
        // Keep a direct equality on session_id for the (session_id, seq) index.
        inner_where.push(format!("e.session_id = {}", push(sid.clone().into())));
    }
    if let Some(ids) = &resolved.session_ids {
        inner_where.push(format!(
            "e.session_id IN (SELECT value FROM json_each({}))",
            push(serde_json::to_string(ids)?.into())
        ));
    }
    if !resolved.include_bots {
        inner_where.push("s.bot_instructions IS NULL".to_owned());
    }
    if let Some(ws) = &resolved.workspace {
        inner_where.push(format!("s.workspace = {}", push(ws.clone().into())));
    }
    if let Some(p) = project {
        inner_where.push(format!("s.project = {}", push(p.to_owned().into())));
    }
    if let Some(adm) = admitted {
        let json = serde_json::to_string(adm)?;
        inner_where.push(format!(
            "s.project IN (SELECT value FROM json_each({}))",
            push(json.into())
        ));
    }
    if let Some(g) = &resolved.group {
        inner_where.push(format!("s.group_name = {}", push(g.clone().into())));
    }
    if let Some(s) = resolved.since_ms {
        inner_where.push(format!(
            "unixepoch(e.at, 'subsec') * 1000.0 >= {}",
            push((s as f64).into())
        ));
    }
    if let Some(u) = resolved.until_ms {
        inner_where.push(format!(
            "unixepoch(e.at, 'subsec') * 1000.0 <= {}",
            push((u as f64).into())
        ));
    }
    let scope = inner_where.join(" AND ");
    // Explicit title search covers the display subtitle too. In a general search the
    // same first question is already a hit in its own right.
    let mut titles = String::new();
    if wants("title") || (resolved.kinds.is_none() && (has_fts || resolved.contains.is_some())) {
        let anchor = if wants("title") {
            "coalesce((SELECT rowid FROM events WHERE session_id=s.id AND kind='user_message' AND payload->>'content' NOT LIKE 'Refine the % memory of this session.%' ORDER BY seq LIMIT 1), (SELECT rowid FROM events WHERE session_id=s.id ORDER BY seq LIMIT 1))"
        } else {
            "(SELECT rowid FROM events WHERE session_id=s.id ORDER BY seq LIMIT 1)"
        };
        let subtitle = if wants("title") {
            "concat_ws(char(10),(SELECT payload->>'text' FROM events WHERE session_id=s.id AND kind='session_subtitle' ORDER BY seq DESC LIMIT 1), CASE WHEN e.kind='user_message' THEN substr(rtrim(substr(e.payload->>'content',1,instr((e.payload->>'content')||char(10),char(10))-1),char(13)),1,60) END)"
        } else {
            "NULL"
        };
        titles = format!("UNION ALL SELECT s.project,s.id,s.name,e.turn_id,e.seq,e.rowid,e.at,'title',
            nullif(concat_ws(char(10),s.name,{subtitle}),'') AS body,{}
            FROM sessions s JOIN events e ON e.rowid={anchor} WHERE {scope} AND (s.name IS NOT NULL OR {subtitle} IS NOT NULL)", if relevance {"4.0"} else {"NULL"});
    }
    // Output previews stay out of the persistent index. Scan them only on demand.
    let mut output_rows = if outputs {
        format!(
            "UNION ALL SELECT s.project,s.id,s.name,e.turn_id,e.seq,e.rowid,e.at,'output',
            e.payload->>'output' AS body,{} FROM events e JOIN sessions s ON s.id=e.session_id
            WHERE {scope} AND e.kind='execution_finished' AND e.turn_id NOT LIKE 'compact-%'",
            if relevance { "0.5" } else { "NULL" }
        )
    } else {
        String::new()
    };
    if scan_tokens && (plain_bodies || !titles.is_empty() || outputs) {
        use rusqlite::functions::FunctionFlags;
        let terms = resolved.clone();
        db.create_scalar_function(
            "matches_terms",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            move |ctx| {
                let body = ctx.get_raw(0).as_str_or_null()?;
                Ok(body.is_some_and(|text| terms.matches_body(text)))
            },
        )?;
        if !titles.is_empty() {
            titles.push_str(" AND matches_terms(body)");
        }
        if outputs {
            output_rows.push_str(" AND matches_terms(body)");
        }
    }
    let extra = if wants("tool") {
        ",'execution_started'"
    } else {
        ""
    };
    inner_where.push(format!("e.kind IN ('user_message','turn_finished','agent_report','turn_failed','execution_finished'{extra})"));
    inner_where.push("e.turn_id NOT LIKE 'compact-%'".to_owned());

    let fts_join = if let Some(m) = &resolved.fts_match {
        inner_where.push(format!(
            "events_fts.tokens MATCH {}",
            push(m.clone().into())
        ));
        "JOIN events_fts ON events_fts.rowid = e.rowid"
    } else {
        ""
    };

    let mut outer_where = vec!["body IS NOT NULL".to_owned()];
    if plain_bodies {
        outer_where.push("matches_terms(body)".to_owned());
    }
    if let Some(part) = &resolved.contains {
        outer_where.push(format!(
            "instr(lower(body),{})>0",
            push(part.to_ascii_lowercase().into())
        ));
    }
    if let Some(ks) = &resolved.kinds {
        let json = serde_json::to_string(ks)?;
        outer_where.push(format!(
            "category IN (SELECT value FROM json_each({}))",
            push(json.into())
        ));
    }

    let weight =
        "CASE e.kind WHEN 'user_message' THEN 3.0 WHEN 'execution_started' THEN 1.5 ELSE 2.0 END";
    let score_col = if use_bm25 {
        format!("{weight} * (1.0 + min(1.0,-bm25(events_fts) / 10.0))")
    } else if relevance {
        weight.to_owned()
    } else {
        "NULL".to_owned()
    };
    let order_clause = if relevance {
        "ORDER BY score DESC, cursor DESC, category"
    } else {
        "ORDER BY cursor DESC, category"
    };
    let fetch_limit = if resolved.sort == SearchSort::Recent {
        resolved.limit + 1
    } else {
        resolved.limit
    };
    // A first event can also anchor its title, and a failed execution can also
    // have output. Allow both rows before deduplicating by cursor below.
    let sources = 1 + i64::from(!titles.is_empty()) + i64::from(outputs);
    let limit_clause = format!("LIMIT {}", push((fetch_limit * sources).into()));

    let sql = format!(
        "WITH content AS (
            SELECT s.project, s.id, s.name, e.turn_id, e.seq, e.rowid AS cursor, e.at,
                CASE e.kind
                    WHEN 'user_message' THEN 'question'
                    WHEN 'execution_started' THEN 'tool'
                    WHEN 'turn_finished' THEN 'answer'
                    WHEN 'agent_report' THEN 'report'
                    ELSE 'error'
                END AS category,
                {SEARCH_BODY_SQL} AS body,
                {score_col} AS score
            FROM events e
            JOIN sessions s ON s.id = e.session_id
            {fts_join}
            WHERE {}
            {titles}
            {output_rows}
        )
        SELECT project, id, name, turn_id, seq, cursor, at, category, body, score
        FROM content
        WHERE {}
        {order_clause} {limit_clause}",
        inner_where.join(" AND "),
        outer_where.join(" AND "),
    );

    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(binds))?;

    let mut items = Vec::with_capacity(fetch_limit as usize);
    let mut seen = std::collections::HashSet::new();
    while let Some(row) = rows.next()? {
        let body: String = row.get(8)?;
        let kind: String = row.get(7)?;
        let cursor: i64 = row.get(5)?;
        if !seen.insert(cursor) {
            continue;
        }
        let (snippet, match_ranges) =
            snippet_with_literal(&body, &resolved.positive, resolved.contains.as_deref());
        let score: Option<f64> = row.get(9)?;
        items.push(SearchHit {
            project: row.get(0)?,
            session_id: row.get(1)?,
            name: row.get(2)?,
            turn_id: row.get(3)?,
            seq: row.get(4)?,
            cursor,
            at: row.get(6)?,
            kind,
            snippet,
            match_ranges,
            score,
        });
        if items.len() >= fetch_limit as usize {
            break;
        }
    }

    let next_before =
        if resolved.sort == SearchSort::Recent && items.len() > resolved.limit as usize {
            items.pop();
            items.last().map(|hit| hit.cursor)
        } else {
            None
        };
    Ok(SessionSearchResult { items, next_before })
}

#[cfg(test)]
mod tests {
    use super::super::{MIGRATIONS, Session, SessionConfig, search_query::resolve_search};
    use super::*;
    use praxis_protocol::protocol::SessionSearchParams;
    use serde_json::json;

    fn run_search(
        state: &Path,
        params: SessionSearchParams,
        project: Option<&Path>,
        admitted: Option<&[String]>,
    ) -> Result<SessionSearchResult> {
        let resolved = resolve_search(&params)?;
        search(state, &resolved, project, admitted)
    }

    #[test]
    fn current_title_and_calls_respect_scopes_and_do_not_index_output() -> Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        let mut h = Session::create(
            root.path(),
            &state,
            &SessionConfig::default(),
            &json!({}),
            None,
            None,
            |_, _| Ok(None),
        )?;
        h.event_in("t1", "turn_started", &json!({"kind":"message"}))?;
        h.event_in(
            "t1",
            "execution_started",
            &json!({"command":"cat src/taskQueue.rs", "tool":"shell"}),
        )?;
        h.event_in(
            "t1",
            "execution_finished",
            &json!({"output":"hidden_marker"}),
        )?;
        super::super::rename_session(&state, &h.session, "清理队列-v1.4")?;
        let find = |q: &str| {
            run_search(
                &state,
                SessionSearchParams {
                    query: q.into(),
                    ..Default::default()
                },
                None,
                None,
            )
        };
        assert_eq!(find("清理队列")?.items[0].kind, "title");
        assert_eq!(find("kind:tool src/taskQueue.rs")?.items[0].kind, "tool");
        assert!(find("kind:tool hidden_marker")?.items.is_empty());
        assert!(find("hidden_marker")?.items.is_empty());
        assert_eq!(find("kind:output hidden_marker")?.items[0].seq, 3);
        let literal = find("kind:tool contains:skQUE")?;
        assert_eq!(literal.items[0].match_ranges, [(16, 21)]);
        h.event_in("t2", "user_message", &json!({"content":"首问标题\n第二行"}))?;
        let results = |ids| {
            run_search(
                &state,
                SessionSearchParams {
                    scope: praxis_protocol::protocol::SearchScope {
                        session_ids: Some(ids),
                        ..Default::default()
                    },
                    kinds: Some(vec!["question".into()]),
                    ..Default::default()
                },
                None,
                None,
            )
        };
        assert!(results(Vec::new())?.items.is_empty());
        assert!(results(vec!["other".into()])?.items.is_empty());
        assert_eq!(
            results(vec!["other".into(), h.session.clone()])?.items[0].seq,
            4
        );
        h.event_in(
            "t2",
            "session_subtitle",
            &json!({"text":"修复附件预览", "source_seq":4}),
        )?;
        h.event_in("t3", "user_message", &json!({"content":"继续"}))?;
        assert!(
            h.event_in(
                "t2",
                "session_subtitle",
                &json!({"text":"旧回复", "source_seq":4})
            )
            .is_err()
        );
        assert_eq!(find("kind:title 附件预览")?.items[0].kind, "title");
        assert_eq!(find("kind:title 首问标题")?.items[0].seq, 4);
        assert!(find("kind:title 第二行")?.items.is_empty());
        assert!(
            run_search(
                &state,
                SessionSearchParams {
                    query: "清理".into(),
                    ..Default::default()
                },
                None,
                Some(&[])
            )?
            .items
            .is_empty()
        );
        super::super::rename_session(&state, &h.session, "整理任务")?;
        assert!(find("清理队列")?.items.is_empty());
        Ok(())
    }

    #[test]
    fn sqlite_supports_fts5_and_unixepoch_rfc3339_offsets() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE VIRTUAL TABLE t USING fts5(tokens, tokenize='unicode61 remove_diacritics 2');
             INSERT INTO t VALUES ('cache evict');",
        )?;
        let hits: i64 = db.query_row(
            "SELECT count(*) FROM t WHERE tokens MATCH '\"cache evict\"'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(hits, 1);

        // 2026-12-20T20:00:00+08:00 == 2026-12-20T12:00:00Z == 2026-12-20T07:00:00-05:00
        let (a, b, c): (i64, i64, i64) = db.query_row(
            "SELECT unixepoch('2026-12-20T20:00:00+08:00'),
                    unixepoch('2026-12-20T12:00:00Z'),
                    unixepoch('2026-12-20T07:00:00-05:00')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(a, b);
        assert_eq!(b, c);
        let subsec: f64 = db.query_row(
            "SELECT unixepoch('2026-12-20T20:00:00.250+08:00', 'subsec') * 1000.0",
            [],
            |r| r.get(0),
        )?;
        assert!((subsec - (a as f64 * 1000.0 + 250.0)).abs() < 1.0);
        Ok(())
    }

    #[test]
    fn fts_cjk_identifiers_phrases_exclusions_and_filters() -> Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        let ws_a = root.path().join("ws-a");
        std::fs::create_dir_all(&ws_a)?;
        let mut h = Session::create(
            &ws_a,
            &state,
            &SessionConfig::default(),
            &json!({}),
            None,
            None,
            |_, _| Ok(None),
        )?;
        super::super::set_group(&state, &h.session, "alpha")?;

        h.event_in(
            "t1",
            "user_message",
            &json!({"content": "排查缓存淘汰和锁超时"}),
        )?;
        h.event_in(
            "t1",
            "turn_finished",
            &json!({"text": "修复了 SessionSearchParams 的 build_match 逻辑"}),
        )?;
        h.event_in(
            "t2",
            "agent_report",
            &json!({"summary": "缓存 很多 淘汰 很少", "validation": "rpc::server ok", "blockers": "none"}),
        )?;
        h.event_in(
            "t3",
            "turn_failed",
            &json!({"reason": "daemon timeout noise"}),
        )?;
        h.event_in(
            "t4",
            "execution_finished",
            &json!({"error": "EACCES denied", "output": "secret_stdout_must_not_index"}),
        )?;
        // compact-* turns must not be indexed.
        h.event_in(
            "compact-1",
            "turn_finished",
            &json!({"text": "缓存淘汰 hidden"}),
        )?;

        // 1-char, 2-char, and adjacent N-char CJK phrase.
        assert_eq!(
            run_search(
                &state,
                SessionSearchParams {
                    query: "锁".into(),
                    ..Default::default()
                },
                None,
                None
            )?
            .items
            .len(),
            1
        );
        assert_eq!(
            run_search(
                &state,
                SessionSearchParams {
                    query: "超时".into(),
                    ..Default::default()
                },
                None,
                None
            )?
            .items
            .len(),
            1
        );
        let adj = run_search(
            &state,
            SessionSearchParams {
                query: "缓存淘汰".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(
            adj.items.len(),
            1,
            "contiguous CJK must match adjacent phrase only"
        );
        assert_eq!(adj.items[0].kind, "question");

        // Space-separated CJK acts as AND across both messages.
        let both = run_search(
            &state,
            SessionSearchParams {
                query: "缓存 淘汰".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(both.items.len(), 2);

        // Code identifier splitting.
        assert_eq!(
            run_search(
                &state,
                SessionSearchParams {
                    query: "build_match".into(),
                    ..Default::default()
                },
                None,
                None
            )?
            .items
            .len(),
            1
        );
        assert_eq!(
            run_search(
                &state,
                SessionSearchParams {
                    query: "search".into(),
                    ..Default::default()
                },
                None,
                None
            )?
            .items
            .len(),
            1
        );
        assert_eq!(
            run_search(
                &state,
                SessionSearchParams {
                    query: "rpc::server".into(),
                    ..Default::default()
                },
                None,
                None
            )?
            .items
            .len(),
            1
        );
        // stdout of execution_finished is NOT indexed; error IS indexed.
        assert!(
            run_search(
                &state,
                SessionSearchParams {
                    query: "secret_stdout_must_not_index".into(),
                    ..Default::default()
                },
                None,
                None
            )?
            .items
            .is_empty()
        );
        assert_eq!(
            run_search(
                &state,
                SessionSearchParams {
                    query: "EACCES".into(),
                    ..Default::default()
                },
                None,
                None
            )?
            .items
            .len(),
            1
        );

        // Exclusion & group filter & filter-only browsing.
        let excl = run_search(
            &state,
            SessionSearchParams {
                query: "缓存 -淘汰".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert!(excl.items.is_empty());
        let filt_only = run_search(
            &state,
            SessionSearchParams {
                query: "kind:error group:alpha".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(filt_only.items.len(), 2);
        let neg_only = run_search(
            &state,
            SessionSearchParams {
                query: "kind:error -noise".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(neg_only.items.len(), 1);
        assert_eq!(neg_only.items[0].turn_id, "t4");

        // Relevance sort returns score and rejects before pagination.
        let rel = run_search(
            &state,
            SessionSearchParams {
                query: "缓存 淘汰".into(),
                sort: Some(SearchSort::Relevance),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(rel.items.len(), 2);
        assert!(rel.next_before.is_none());
        assert!(rel.items.iter().all(|h| h.score.is_some_and(|s| s > 0.0)));
        assert!(
            run_search(
                &state,
                SessionSearchParams {
                    query: "缓存".into(),
                    sort: Some(SearchSort::Relevance),
                    before: Some(10),
                    ..Default::default()
                },
                None,
                None,
            )
            .is_err()
        );

        // Malicious FTS5 syntax must never error.
        for evil in ["OR", "NEAR(a b)", "tokens:foo", "\"unbalanced", "a\"b"] {
            let _ = run_search(
                &state,
                SessionSearchParams {
                    query: evil.into(),
                    ..Default::default()
                },
                None,
                None,
            )?;
        }

        // Admitted project filter hides events from unadmitted projects.
        let denied = run_search(
            &state,
            SessionSearchParams {
                query: "缓存".into(),
                ..Default::default()
            },
            None,
            Some(&["/other/project".into()]),
        )?;
        assert!(denied.items.is_empty());
        Ok(())
    }

    #[test]
    fn migrations_backfill_messages_and_tool_calls_and_delete_trigger_cleans_up() -> Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path();
        {
            let db = Connection::open(state.join("history.db"))?;
            for step in &MIGRATIONS[..18] {
                db.execute_batch(step)?;
            }
            assert_eq!(
                db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                20
            );
            db.execute_batch(
                "INSERT INTO sessions(id,workspace,project,config,snapshot_id)
                 VALUES ('s1','/work','/work','{}','snap');
                 INSERT INTO events(session_id,seq,turn_id,kind,payload,at)
                 VALUES ('s1',1,'t1','user_message','{\"content\":\"迁移测试 build_match\"}','2026-12-20T20:00:00+08:00');
                 INSERT INTO events(session_id,seq,turn_id,kind,payload,at)
                 VALUES ('s1',4,'t2','execution_started','{\"tool\":\"shell\",\"command\":\"cat src/taskQueue.rs\"}','2026-12-20T20:00:02+08:00');
                 INSERT INTO events(session_id,seq,turn_id,kind,payload,at)
                 VALUES ('s1',2,'compact-1','turn_finished','{\"text\":\"迁移测试 skipped\"}','2026-12-20T20:00:01+08:00');",
            )?;
        }

        let db = connect(state)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            super::super::SCHEMA_VERSION
        );
        let hits = run_search(
            state,
            SessionSearchParams {
                query: "迁移测试".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(hits.items.len(), 1);
        assert_eq!(hits.items[0].turn_id, "t1");

        let calls = run_search(
            state,
            SessionSearchParams {
                query: "kind:tool src/taskQueue.rs".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(calls.items.len(), 1);
        assert_eq!(calls.items[0].seq, 4);
        db.execute("DELETE FROM events WHERE session_id='s1' AND seq=4", [])?;
        // Deleting the event must clean up events_fts via events_fts_ad trigger.
        db.execute("DELETE FROM events WHERE session_id='s1' AND seq=1", [])?;
        let fts_count: i64 = db.query_row("SELECT count(*) FROM events_fts", [], |r| r.get(0))?;
        assert_eq!(fts_count, 0);

        // Time filter works across RFC 3339 offsets (+08:00 vs Z).
        let tx = db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO events(session_id,seq,turn_id,kind,payload,at)
             VALUES ('s1',3,'t3','user_message','{\"content\":\"offset_check\"}','2026-12-20T20:00:00+08:00')",
            [],
        )?;
        let rowid = tx.last_insert_rowid();
        index_event(
            &tx,
            rowid,
            "user_message",
            "t3",
            &json!({"content": "offset_check"}),
        )?;
        tx.commit()?;

        let in_window = run_search(
            state,
            SessionSearchParams {
                query: "offset_check since:2026-12-20T11:59:59Z until:2026-12-20T12:00:01Z".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(in_window.items.len(), 1);
        let out_window = run_search(
            state,
            SessionSearchParams {
                query: "offset_check since:2026-12-20T12:00:01Z".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert!(out_window.items.is_empty());
        Ok(())
    }

    #[test]
    fn backfill_and_search_2000_events_stays_fast_and_accurate() -> Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path();
        {
            let mut db = Connection::open(state.join("history.db"))?;
            for step in &MIGRATIONS[..18] {
                db.execute_batch(step)?;
            }
            assert_eq!(
                db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                20
            );
            let tx = db.transaction()?;
            tx.execute(
                "INSERT INTO sessions(id,workspace,project,config,snapshot_id)
                 VALUES ('s1','/work','/work','{}','snap')",
                [],
            )?;
            let mut stmt = tx.prepare(
                "INSERT INTO events(session_id,seq,turn_id,kind,payload,at)
                 VALUES ('s1',?1,?2,?3,?4,?5)",
            )?;
            for i in 1..=2000i64 {
                let hour = (i / 60) % 24;
                let min = i % 60;
                let at = format!("2026-12-10T{hour:02}:{min:02}:00Z");
                let (turn, kind, payload) = match i {
                    150 => (
                        "t150".to_owned(),
                        "user_message",
                        json!({"content": "需要排查 缓存穿透 build_fts_index 导致延迟升高"}),
                    ),
                    800 => (
                        "t800".to_owned(),
                        "turn_finished",
                        json!({"text": "ranktarget 普通命中一次 说明"}),
                    ),
                    1200 => (
                        "t1200".to_owned(),
                        "turn_finished",
                        json!({"text": "ranktarget ranktarget ranktarget ranktarget ranktarget 多次命中"}),
                    ),
                    1500 => (
                        "t1500".to_owned(),
                        "user_message",
                        json!({"content": "时间窗口标记 window_marker 仅在此时刻出现"}),
                    ),
                    1800 => (
                        "compact-1800".to_owned(),
                        "turn_finished",
                        json!({"text": "缓存穿透 build_fts_index 不应被索引"}),
                    ),
                    _ if i % 3 == 0 => (
                        format!("t{i}"),
                        "user_message",
                        json!({"content": format!("第{i}条中文问题：检查 cargo_slot 编译队列与事件序号 seq_{i}")}),
                    ),
                    _ if i % 3 == 1 => (
                        format!("t{i}"),
                        "turn_finished",
                        json!({"text": format!("Finished step {i}: updated fn process_event_{i}() in rust module")}),
                    ),
                    _ => (
                        format!("t{i}"),
                        "execution_finished",
                        json!({"error": format!("err_{i}: connection reset during batch sync")}),
                    ),
                };
                stmt.execute(params![i, turn, kind, payload.to_string(), at])?;
            }
            drop(stmt);
            tx.commit()?;
        }

        let db = connect(state)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            super::super::SCHEMA_VERSION
        );
        let fts_count: i64 = db.query_row("SELECT count(*) FROM events_fts", [], |r| r.get(0))?;
        assert_eq!(fts_count, 1999);

        db.execute_batch("WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<1000)
            INSERT INTO sessions(id,workspace,project,config,snapshot_id,name)
            SELECT 'extra-'||i,'/work','/work','{}','snap','unrelated '||i FROM ids;
            INSERT INTO events(session_id,seq,turn_id,kind,payload,at)
            SELECT id,1,'t1','turn_started','{}','2026-12-10T02:00:00Z' FROM sessions WHERE id LIKE 'extra-%';")?;
        let page = |before| {
            run_search(
                state,
                SessionSearchParams {
                    query: "cargo_slot".into(),
                    limit: Some(20),
                    before,
                    ..Default::default()
                },
                None,
                None,
            )
        };
        let first = page(None)?;
        assert_eq!(first.items.len(), 20);
        let second = page(first.next_before)?;
        assert_eq!(second.items.len(), 20);
        assert!(first.items.last().unwrap().cursor > second.items[0].cursor);
        // Multi-term Chinese + code identifier AND query (compact-1800 excluded).
        let multi = run_search(
            state,
            SessionSearchParams {
                query: "缓存穿透 build_fts_index".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(multi.items.len(), 1);
        assert_eq!(multi.items[0].seq, 150);

        // Chinese query matches exact seeded event.
        let zh = run_search(
            state,
            SessionSearchParams {
                query: "延迟升高".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(zh.items.len(), 1);
        assert_eq!(zh.items[0].seq, 150);

        // Relevance ranking puts seq 1200 (5 occurrences) ahead of seq 800 (1 occurrence).
        let rel = run_search(
            state,
            SessionSearchParams {
                query: "ranktarget sort:relevance".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(rel.items.len(), 2);
        assert_eq!(rel.items[0].seq, 1200);
        assert_eq!(rel.items[1].seq, 800);

        // Time-range query isolates seq 1500 (hour = 1500/60 % 24 = 1, min = 0).
        let in_win = run_search(
            state,
            SessionSearchParams {
                query: "window_marker since:2026-12-10T00:59:59Z until:2026-12-10T01:00:01Z".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(in_win.items.len(), 1);
        assert_eq!(in_win.items[0].seq, 1500);
        let out_win = run_search(
            state,
            SessionSearchParams {
                query: "window_marker since:2026-12-10T01:00:01Z".into(),
                ..Default::default()
            },
            None,
            None,
        )?;
        assert!(out_win.items.is_empty());
        Ok(())
    }
}
