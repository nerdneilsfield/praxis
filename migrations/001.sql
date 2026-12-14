PRAGMA journal_mode=WAL;
CREATE TABLE sessions(
  id TEXT PRIMARY KEY, workspace TEXT NOT NULL,
  config TEXT NOT NULL, snapshot_id TEXT NOT NULL, parent_session TEXT);
CREATE TABLE snapshots(
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
  body TEXT NOT NULL);
CREATE TABLE events(
  session_id TEXT, seq INTEGER, turn_id TEXT NOT NULL,
  kind TEXT NOT NULL, payload TEXT NOT NULL,
  PRIMARY KEY(session_id, seq));
CREATE TABLE artifacts(
  id TEXT NOT NULL, session_id TEXT NOT NULL,
  path TEXT NOT NULL, size INTEGER NOT NULL,
  PRIMARY KEY(session_id,id));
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
PRAGMA user_version=3;
