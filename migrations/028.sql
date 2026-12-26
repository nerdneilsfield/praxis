-- The terminal event is the receipt, including for restart recovery.
CREATE UNIQUE INDEX decision_receipt ON events(session_id, json_extract(payload,'$.decision_id'))
WHERE kind='decision_resolved';

CREATE INDEX decision_request ON events(session_id, json_extract(payload,'$.decision_id'))
WHERE kind='decision_opened';
PRAGMA user_version = 30;
