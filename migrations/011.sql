-- When each event was written, in Unix seconds; 0 for events written before.
ALTER TABLE events ADD COLUMN at INTEGER NOT NULL DEFAULT 0;
PRAGMA user_version=13;
