-- Existing explicitly armed callbacks continue to deliver the full reply.
ALTER TABLE notifies ADD COLUMN automatic INTEGER NOT NULL DEFAULT 0;
PRAGMA user_version=14;
