-- Daemon-managed persistent jobs surviving across turns.
CREATE TABLE IF NOT EXISTS jobs (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  name TEXT,
  command TEXT NOT NULL,
  cwd TEXT NOT NULL,
  state TEXT NOT NULL,
  pid INTEGER,
  output_id TEXT NOT NULL,
  log_path TEXT NOT NULL,
  exit_code INTEGER,
  reason TEXT,
  stopped_by TEXT,
  wake INTEGER NOT NULL DEFAULT 0,
  wake_status TEXT NOT NULL DEFAULT 'none',
  wake_seq INTEGER,
  created_at INTEGER NOT NULL,
  started_at INTEGER,
  ended_at INTEGER
);
CREATE INDEX IF NOT EXISTS jobs_session_created ON jobs(session_id, created_at DESC);
PRAGMA user_version=15;
