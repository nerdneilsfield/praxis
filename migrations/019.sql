-- FTS5 search index over user-facing event fields.
CREATE VIRTUAL TABLE IF NOT EXISTS events_fts USING fts5(tokens, tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS events_fts_ad AFTER DELETE ON events
BEGIN
    DELETE FROM events_fts WHERE rowid = OLD.rowid;
END;
PRAGMA user_version=21;
