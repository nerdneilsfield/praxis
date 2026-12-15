-- A session's project: the main checkout of its git repository, or the
-- directory itself when it is not a git checkout. Filled in by the process
-- that opens the database; SQL cannot ask git.
ALTER TABLE sessions ADD COLUMN project TEXT;
PRAGMA user_version=9;
