-- Track session backend ('native' | 'acp'), configured ACP profile, and external ACP session id.
ALTER TABLE sessions ADD COLUMN backend TEXT NOT NULL DEFAULT 'native';
ALTER TABLE sessions ADD COLUMN backend_profile TEXT;
ALTER TABLE sessions ADD COLUMN acp_session_id TEXT;

PRAGMA user_version = 23;
