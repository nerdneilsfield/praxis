-- Forks requested by a model session. The fork remains a top-level session;
-- this relation lets its parent wait for and control it through agent.*.
CREATE TABLE IF NOT EXISTS session_forks (
    child TEXT PRIMARY KEY,
    parent TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS session_forks_parent ON session_forks(parent);
PRAGMA user_version=12;
