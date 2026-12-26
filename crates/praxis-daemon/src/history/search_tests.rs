use super::*;
use crate::rpc::types::{SessionSearchParams, SessionSearchResult};
fn run_search(state: &Path, params: SessionSearchParams) -> Result<SessionSearchResult> {
    search(state, &resolve_search(&params)?, None, None)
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
    )?;
    assert_eq!(imported_hits.items.len(), 1);
    Ok(())
}
