-- W2: independent object/event-scoped watches; dedup reuses persisted inbox_queued/session_notice events.
DROP INDEX IF EXISTS watches_pair;
ALTER TABLE watches ADD COLUMN source_id TEXT;
ALTER TABLE watches ADD COLUMN prompt TEXT;
ALTER TABLE watches ADD COLUMN last_cursor INTEGER NOT NULL DEFAULT 0;
ALTER TABLE watches ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE watches ADD COLUMN scoped INTEGER NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS watches_target ON watches(target);
PRAGMA user_version=19;
