CREATE TABLE tasks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    parent_id INTEGER REFERENCES tasks(id),
    title TEXT NOT NULL,
    notes TEXT NOT NULL,
    creator TEXT NOT NULL,
    assignee TEXT,
    status TEXT NOT NULL,
    start_date TEXT,
    due_date TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    updated_at INTEGER NOT NULL
);
CREATE INDEX tasks_parent ON tasks(parent_id);
PRAGMA user_version = 37;
