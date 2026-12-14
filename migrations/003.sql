-- A session may carry a name. Names are unique across the daemon; several
-- sessions may have no name.
ALTER TABLE sessions ADD COLUMN name TEXT;
CREATE UNIQUE INDEX IF NOT EXISTS sessions_name ON sessions(name) WHERE name IS NOT NULL;
PRAGMA user_version=5;
