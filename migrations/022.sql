-- Support archiving sessions so they can be hidden from default session lists.
ALTER TABLE sessions ADD COLUMN archived_at INTEGER;

PRAGMA user_version = 24;
