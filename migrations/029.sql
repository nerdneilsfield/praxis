-- One file restore in flight per workspace. The row is committed before the
-- first file changes and deleted by the transaction that records the outcome,
-- so a row that outlives its lock belongs to an interrupted restore. Each
-- file row tells the version the restore found from the one it wrote; both
-- NULL is a file that did not exist.
CREATE TABLE workspace_ops (
    id TEXT PRIMARY KEY,
    workspace TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE workspace_op_files (
    op_id TEXT NOT NULL,
    path TEXT NOT NULL,
    pre_mode INTEGER,
    pre_size INTEGER,
    pre_sha256 TEXT,
    post_mode INTEGER,
    post_size INTEGER,
    post_sha256 TEXT,
    PRIMARY KEY (op_id, path)
) WITHOUT ROWID;

PRAGMA user_version = 31;
