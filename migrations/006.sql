-- Worker worktrees, question/reply, and session groups.
ALTER TABLE sessions ADD COLUMN group_name TEXT;
ALTER TABLE sessions ADD COLUMN worktree_branch TEXT;
ALTER TABLE sessions ADD COLUMN worktree_base TEXT;
CREATE TABLE IF NOT EXISTS groups (
    name TEXT PRIMARY KEY,
    creator TEXT
);
CREATE TABLE IF NOT EXISTS questions (
    id TEXT PRIMARY KEY,
    asker TEXT NOT NULL,
    asker_depth INTEGER NOT NULL,
    target TEXT NOT NULL,
    turn_id TEXT,
    text TEXT NOT NULL,
    answer TEXT,
    resolved INTEGER NOT NULL DEFAULT 0,
    waiting INTEGER NOT NULL DEFAULT 0
);
PRAGMA user_version=8;
