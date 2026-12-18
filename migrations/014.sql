-- J5: metadata for named session artifacts and published results.
ALTER TABLE artifacts ADD COLUMN name TEXT;
ALTER TABLE artifacts ADD COLUMN mime TEXT;
ALTER TABLE artifacts ADD COLUMN turn_id TEXT;
ALTER TABLE artifacts ADD COLUMN sha256 TEXT;
ALTER TABLE artifacts ADD COLUMN created_at INTEGER;
CREATE INDEX IF NOT EXISTS artifacts_session_turn ON artifacts(session_id, turn_id);

CREATE TABLE IF NOT EXISTS published_results (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  title TEXT NOT NULL,
  text TEXT NOT NULL,
  files_json TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS published_results_session ON published_results(session_id, created_at DESC);
PRAGMA user_version=16;
