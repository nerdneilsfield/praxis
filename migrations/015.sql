CREATE TABLE schedule_runs (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 schedule_id TEXT NOT NULL,
 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
 created_by TEXT,
 prompt TEXT NOT NULL,
 scheduled_at INTEGER NOT NULL,
 queued_at INTEGER NOT NULL,
 seq INTEGER NOT NULL
);
CREATE INDEX schedule_runs_plan ON schedule_runs(schedule_id,id);
CREATE INDEX schedule_runs_target ON schedule_runs(session_id,id);
CREATE INDEX schedule_delivery ON events(session_id,json_extract(payload,'$.source_seq'))
 WHERE kind IN ('user_message','inbox_dismissed');
CREATE INDEX schedule_turn ON events(session_id,turn_id,seq);
PRAGMA user_version=17;
