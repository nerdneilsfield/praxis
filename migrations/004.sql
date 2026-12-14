-- Watches live in the state database, not in a session's history.
-- One watch per holder and target; a new one replaces the old row.
CREATE TABLE IF NOT EXISTS watches (
    id TEXT PRIMARY KEY,
    holder TEXT NOT NULL,
    target TEXT NOT NULL,
    on_kinds TEXT NOT NULL,
    wake INTEGER NOT NULL,
    once INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS watches_pair ON watches(holder, target);
PRAGMA user_version=6;
