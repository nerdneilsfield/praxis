-- Batch 1C: core indexes for hot event, job, watch, question, session, and artifact queries.
CREATE INDEX IF NOT EXISTS events_session_kind_seq ON events(session_id, kind, seq);
CREATE INDEX IF NOT EXISTS events_model_usage ON events(session_id) WHERE kind = 'model_usage';
CREATE INDEX IF NOT EXISTS jobs_pending_wake ON jobs(ended_at, created_at) WHERE wake = 1 AND wake_status = 'pending' AND state IN ('succeeded', 'failed');
CREATE INDEX IF NOT EXISTS watches_scoped ON watches(id) WHERE scoped = 1;
CREATE INDEX IF NOT EXISTS watches_holder ON watches(holder);
CREATE INDEX IF NOT EXISTS questions_unresolved ON questions(target, turn_id) WHERE resolved = 0;
CREATE INDEX IF NOT EXISTS sessions_parent ON sessions(parent_session);
CREATE INDEX IF NOT EXISTS sessions_group ON sessions(group_name);
CREATE INDEX IF NOT EXISTS sessions_project ON sessions(project);
CREATE INDEX IF NOT EXISTS artifacts_id ON artifacts(id);
PRAGMA user_version=20;
