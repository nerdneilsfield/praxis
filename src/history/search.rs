use super::{connect, project_key};
use crate::{
    Result,
    rpc::types::{SearchHit, SessionSearchParams, SessionSearchResult},
};
use rusqlite::params;
use std::path::Path;

/// Read only committed, user-facing fields. In particular, don't use peerHistory:
/// opening a search result must not acknowledge another agent's completion.
pub(crate) fn search(
    state: &Path,
    params: &SessionSearchParams,
    project: Option<&Path>,
    admitted: Option<&[String]>,
) -> Result<SessionSearchResult> {
    let query = params.query.trim();
    let limit = params.limit.unwrap_or(20);
    if query.is_empty() || !(1..=100).contains(&limit) {
        return Err("search requires a query and a limit between 1 and 100".into());
    }
    let project = project
        .map(|p| project_key(&p.canonicalize()?))
        .transpose()?;
    if !state.join("history.db").exists() {
        return Ok(SessionSearchResult::default());
    }
    let db = connect(&state.canonicalize()?)?;
    // Keep a direct equality on session_id for the (session_id, seq) index.
    let session_filter = if params.scope.session_id.is_some() {
        "AND e.session_id = ?1"
    } else {
        ""
    };
    let mut stmt = db.prepare(&format!(
        "WITH content AS (
            SELECT s.project, s.id, s.name, e.turn_id, e.seq, e.rowid AS cursor, e.at,
                CASE e.kind
                    WHEN 'user_message' THEN 'question'
                    WHEN 'turn_finished' THEN 'answer'
                    WHEN 'agent_report' THEN 'report'
                    ELSE 'error'
                END AS category,
                CASE e.kind
                    WHEN 'user_message' THEN payload->>'content'
                    WHEN 'turn_finished' THEN payload->>'text'
                    WHEN 'agent_report' THEN concat_ws(char(10), payload->>'summary',
                        payload->>'validation', payload->>'blockers')
                    WHEN 'turn_failed' THEN payload->>'reason'
                    WHEN 'execution_finished' THEN substr(payload->>'error', 1, 512)
                END AS body
            FROM events e JOIN sessions s ON s.id=e.session_id
            WHERE e.rowid < ?2 {session_filter}
              AND (?3 IS NULL OR s.project=?3)
              AND (?4 IS NULL OR s.project IN (SELECT value FROM json_each(?4)))
              AND e.kind IN ('user_message','turn_finished','agent_report','turn_failed','execution_finished')
              AND e.turn_id NOT LIKE 'compact-%'
        )
        SELECT project,id,name,turn_id,seq,cursor,at,category,
            substr(body, max(1, instr(lower(body), lower(?5))-40), 160)
        FROM content
        WHERE (?6 IS NULL OR category IN (SELECT value FROM json_each(?6)))
          AND instr(lower(body), lower(?5)) > 0
        ORDER BY cursor DESC LIMIT ?7"
    ))?;
    let mut items = stmt
        .query_map(
            params![
                params.scope.session_id,
                params.before.unwrap_or(i64::MAX),
                project,
                admitted.map(serde_json::to_string).transpose()?,
                query,
                params
                    .kinds
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                limit + 1,
            ],
            |row| {
                Ok(SearchHit {
                    project: row.get(0)?,
                    session_id: row.get(1)?,
                    name: row.get(2)?,
                    turn_id: row.get(3)?,
                    seq: row.get(4)?,
                    cursor: row.get(5)?,
                    at: row.get(6)?,
                    kind: row.get(7)?,
                    snippet: row.get(8)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next_before = if items.len() > limit as usize {
        items.pop();
        items.last().map(|hit| hit.cursor)
    } else {
        None
    };
    Ok(SessionSearchResult { items, next_before })
}
