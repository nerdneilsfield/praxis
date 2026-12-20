-- Immutable agent handoff snapshots referencing session history and optional archived artifacts.
CREATE TABLE IF NOT EXISTS handoffs (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    through_seq INTEGER NOT NULL,
    before_count INTEGER NOT NULL,
    after_count INTEGER NOT NULL,
    format TEXT NOT NULL,
    payload TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_handoffs_session_created ON handoffs(session_id, created_at DESC);
PRAGMA user_version=22;
