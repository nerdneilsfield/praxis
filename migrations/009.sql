-- Scheduled prompts delivered by the daemon.
CREATE TABLE IF NOT EXISTS schedules (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    prompt TEXT NOT NULL,
    kind TEXT NOT NULL,
    spec TEXT NOT NULL,
    next_at INTEGER NOT NULL,
    created_by TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS schedules_due ON schedules(next_at);
CREATE INDEX IF NOT EXISTS schedules_session ON schedules(session_id);
PRAGMA user_version=11;
