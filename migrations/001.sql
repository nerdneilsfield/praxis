PRAGMA journal_mode=WAL;
CREATE TABLE sessions(
  id TEXT PRIMARY KEY, workspace TEXT NOT NULL,
  config TEXT NOT NULL, snapshot_id TEXT NOT NULL);
CREATE TABLE snapshots(
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
  body TEXT NOT NULL);
CREATE TABLE events(
  session_id TEXT, seq INTEGER, turn_id TEXT NOT NULL,
  kind TEXT NOT NULL, payload TEXT NOT NULL,
  PRIMARY KEY(session_id, seq));
CREATE TABLE artifacts(
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
  path TEXT NOT NULL, size INTEGER NOT NULL);
PRAGMA user_version=1;
