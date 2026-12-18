-- W2: independent object/event-scoped watches with delivery deduplication.
DROP INDEX IF EXISTS watches_pair;
ALTER TABLE watches ADD COLUMN source_id TEXT;
ALTER TABLE watches ADD COLUMN prompt TEXT;
ALTER TABLE watches ADD COLUMN last_cursor INTEGER NOT NULL DEFAULT 0;
ALTER TABLE watches ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE watches ADD COLUMN scoped INTEGER NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS watch_deliveries (
  watch_id TEXT NOT NULL,
  event_cursor INTEGER NOT NULL,
  delivered_at INTEGER NOT NULL,
  PRIMARY KEY (watch_id, event_cursor)
);
CREATE INDEX IF NOT EXISTS watches_target ON watches(target);
PRAGMA user_version=19;
