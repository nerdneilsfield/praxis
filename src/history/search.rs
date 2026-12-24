use super::{
    connect, project_key,
    search_query::{ResolvedSearch, build_snippet_and_ranges, tokenize_for_fts},
};
use crate::{
    Result,
    rpc::types::{SearchHit, SearchSort, SessionSearchResult},
};
use rusqlite::{Connection, Transaction, params};
use serde_json::Value;
use std::path::Path;

const SEARCH_BODY_SQL: &str = "CASE e.kind
    WHEN 'user_message' THEN e.payload->>'content'
    WHEN 'turn_finished' THEN e.payload->>'text'
    WHEN 'agent_report' THEN concat_ws(char(10), e.payload->>'summary',
        e.payload->>'validation', e.payload->>'blockers')
    WHEN 'turn_failed' THEN e.payload->>'reason'
    WHEN 'execution_finished' THEN substr(e.payload->>'error', 1, 512)
END";

/// Extract the searchable user-facing body from an event payload.
/// Excludes `compact-*` turns and ignores stdout/command/images in `execution_finished`.
pub(crate) fn extract_search_body(kind: &str, turn: &str, payload: &Value) -> Option<String> {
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
pub(crate) fn index_event(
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
pub(crate) fn backfill_fts(tx: &Transaction<'_>) -> Result<()> {
    index_events_where(tx, None)
}

/// Index every searchable event belonging to one session (e.g. after bulk fork copy).
pub(crate) fn index_session_events(tx: &Transaction<'_>, session: &str) -> Result<()> {
    index_events_where(tx, Some(session))
}

fn index_events_where(tx: &Transaction<'_>, session: Option<&str>) -> Result<()> {
    let sql = if session.is_some() {
        format!(
            "SELECT e.rowid, {SEARCH_BODY_SQL}
             FROM events e
             WHERE e.session_id = ?1
               AND e.kind IN ('user_message','turn_finished','agent_report','turn_failed','execution_finished')
               AND e.turn_id NOT LIKE 'compact-%'"
        )
    } else {
        format!(
            "SELECT e.rowid, {SEARCH_BODY_SQL}
             FROM events e
             WHERE e.kind IN ('user_message','turn_finished','agent_report','turn_failed','execution_finished')
               AND e.turn_id NOT LIKE 'compact-%'"
        )
    };
    let mut select = tx.prepare(&sql)?;
    let mut insert = tx.prepare("INSERT INTO events_fts(rowid, tokens) VALUES (?1, ?2)")?;
    let mut rows = if let Some(s) = session {
        select.query(params![s])?
    } else {
        select.query([])?
    };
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
pub(crate) fn search(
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
    let use_bm25 = has_fts && resolved.sort == SearchSort::Relevance;
    let needs_rust_neg = !has_fts && !resolved.negative.is_empty();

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
    inner_where.push(
        "e.kind IN ('user_message','turn_finished','agent_report','turn_failed','execution_finished')"
            .to_owned(),
    );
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
    if let Some(ks) = &resolved.kinds {
        let json = serde_json::to_string(ks)?;
        outer_where.push(format!(
            "category IN (SELECT value FROM json_each({}))",
            push(json.into())
        ));
    }

    let score_col = if use_bm25 {
        "-bm25(events_fts)"
    } else {
        "NULL"
    };
    let order_clause = if use_bm25 {
        "ORDER BY score DESC, cursor DESC"
    } else {
        "ORDER BY cursor DESC"
    };
    let fetch_limit = if resolved.sort == SearchSort::Recent {
        resolved.limit + 1
    } else {
        resolved.limit
    };
    let limit_clause = if needs_rust_neg {
        String::new()
    } else {
        format!("LIMIT {}", push(fetch_limit.into()))
    };

    let sql = format!(
        "WITH content AS (
            SELECT s.project, s.id, s.name, e.turn_id, e.seq, e.rowid AS cursor, e.at,
                CASE e.kind
                    WHEN 'user_message' THEN 'question'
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
    while let Some(row) = rows.next()? {
        let body: String = row.get(8)?;
        if needs_rust_neg && resolved.has_negative_match(&body) {
            continue;
        }
        let (snippet, match_ranges) = build_snippet_and_ranges(&body, &resolved.positive);
        let score: Option<f64> = row.get(9)?;
        items.push(SearchHit {
            project: row.get(0)?,
            session_id: row.get(1)?,
            name: row.get(2)?,
            turn_id: row.get(3)?,
            seq: row.get(4)?,
            cursor: row.get(5)?,
            at: row.get(6)?,
            kind: row.get(7)?,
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
    use super::*;
    use crate::history::{History, MIGRATIONS, SessionConfig, search_query::resolve_search};
    use crate::rpc::types::SessionSearchParams;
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
        let mut h = History::create(&ws_a, &state, &SessionConfig::default(), &json!({}), None)?;
        crate::history::set_group(&state, &h.session, "alpha")?;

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
    fn migration_v20_to_v21_backfills_and_delete_trigger_cleans_up() -> Result<()> {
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
                 VALUES ('s1',2,'compact-1','turn_finished','{\"text\":\"迁移测试 skipped\"}','2026-12-20T20:00:01+08:00');",
            )?;
        }

        let db = connect(state)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            crate::history::SCHEMA_VERSION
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
    fn fork_and_portable_import_index_fts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        let ws = root.path().join("ws");
        std::fs::create_dir_all(&ws)?;
        let mut h = History::create(&ws, &state, &SessionConfig::default(), &json!({}), None)?;
        h.event_in("t1", "turn_started", &json!({"kind": "message"}))?;
        h.event_in("t1", "user_message", &json!({"content": "fork_needle"}))?;
        h.event_in("t1", "turn_finished", &json!({"text": "done"}))?;

        let forked = h.fork_at(None, &[], Some("t1".into()), None, None)?;
        let found = run_search(
            &state,
            SessionSearchParams {
                query: "fork_needle".into(),
                scope: crate::rpc::types::SearchScope {
                    session_id: Some(forked.session_id.clone()),
                    ..Default::default()
                },
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(found.items.len(), 1);

        // Export & import bundle into a fresh state directory.
        let bundle = root.path().join("bundle.tar.gz");
        crate::portable::export_session(
            &state,
            &crate::rpc::types::SessionExportParams {
                session_id: h.session.clone(),
                output: bundle.to_string_lossy().into_owned(),
                include_artifacts: false,
                through_turn: None,
                workspace: None,
                origin: None,
            },
        )?;
        let state2 = root.path().join("state2");
        std::fs::create_dir_all(&state2)?;
        let cfg = crate::portable::test_import_config(&state2, &ws)?;
        let imported = crate::portable::import_session(&cfg, &bundle)?;
        let imported_hits = run_search(
            &state2,
            SessionSearchParams {
                query: "fork_needle".into(),
                scope: crate::rpc::types::SearchScope {
                    session_id: Some(imported.session_id),
                    ..Default::default()
                },
                ..Default::default()
            },
            None,
            None,
        )?;
        assert_eq!(imported_hits.items.len(), 1);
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
            crate::history::SCHEMA_VERSION
        );
        let fts_count: i64 = db.query_row("SELECT count(*) FROM events_fts", [], |r| r.get(0))?;
        assert_eq!(fts_count, 1999);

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
