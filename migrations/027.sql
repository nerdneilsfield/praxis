-- Existing bots keep their private directory and global reach.
ALTER TABLE sessions ADD COLUMN workspace_bot INTEGER NOT NULL DEFAULT 0;
PRAGMA user_version = 29;
