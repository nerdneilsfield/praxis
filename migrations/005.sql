-- Wake accounting and one-shot finish callbacks. Watches stay one row per
-- holder and target; a notify is bound to one turn and must not replace them.
ALTER TABLE sessions ADD COLUMN unattended_wakes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE watches ADD COLUMN setter_depth INTEGER NOT NULL DEFAULT 0;
CREATE TABLE IF NOT EXISTS notifies (
    id TEXT PRIMARY KEY,
    holder TEXT NOT NULL,
    depth INTEGER NOT NULL,
    target TEXT NOT NULL,
    source_seq INTEGER,
    turn_id TEXT
);
CREATE INDEX IF NOT EXISTS notifies_turn ON notifies(target, turn_id);
PRAGMA user_version=7;
