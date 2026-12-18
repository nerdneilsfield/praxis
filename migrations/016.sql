ALTER TABLE sessions ADD COLUMN read_through INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET read_through=COALESCE((SELECT MAX(seq) FROM events WHERE session_id=sessions.id),0);
PRAGMA user_version=18;
