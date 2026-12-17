-- When each event was written, as RFC 3339 local time; '' for events written before.
ALTER TABLE events ADD COLUMN at TEXT NOT NULL DEFAULT '';
PRAGMA user_version=13;
