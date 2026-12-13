CREATE TABLE workspace_turns(
  session_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  status TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY(session_id, turn_id));
CREATE TABLE workspace_files(
  session_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  side TEXT NOT NULL,
  path TEXT NOT NULL,
  mode INTEGER NOT NULL,
  size INTEGER NOT NULL,
  data BLOB NOT NULL,
  PRIMARY KEY(session_id, turn_id, side, path));
PRAGMA user_version=2;
