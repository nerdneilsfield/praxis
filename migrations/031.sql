-- Separate system quota-recovery wakes from user-managed plans, and track
-- schedule revisions, in-flight deliveries and their revocation windows.
ALTER TABLE schedules ADD COLUMN purpose TEXT NOT NULL DEFAULT 'user';
ALTER TABLE schedules ADD COLUMN version INTEGER NOT NULL DEFAULT 1;
ALTER TABLE schedules ADD COLUMN claimed_at INTEGER;
UPDATE schedules SET purpose='quota_park', created_by=NULL WHERE created_by='quota-park';

CREATE TABLE schedule_deliveries (
    schedule_id TEXT NOT NULL,
    scheduled_at INTEGER NOT NULL,
    session_id TEXT NOT NULL,
    purpose TEXT NOT NULL,
    state TEXT NOT NULL,
    reason TEXT,
    event_seq INTEGER,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    PRIMARY KEY (schedule_id, scheduled_at)
);
CREATE INDEX schedule_deliveries_event ON schedule_deliveries(event_seq);
CREATE INDEX schedule_deliveries_session ON schedule_deliveries(session_id, state);
PRAGMA user_version = 33;
