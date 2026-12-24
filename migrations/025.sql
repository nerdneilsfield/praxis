CREATE TABLE workspace_redo (
    workspace TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    branch TEXT NOT NULL,
    turn TEXT NOT NULL,
    source_seq INTEGER NOT NULL,
    branch_seq INTEGER NOT NULL
);

CREATE VIEW workspace_redo_ready AS
SELECT * FROM workspace_redo
WHERE source_seq = (SELECT max(seq) FROM events WHERE session_id = source
                    AND kind NOT IN ('decision_opened', 'decision_resolved'))
  AND branch_seq = (SELECT coalesce(max(seq), 0) FROM events WHERE session_id = branch
                    AND kind NOT IN ('decision_opened', 'decision_resolved'));

PRAGMA user_version = 27;
