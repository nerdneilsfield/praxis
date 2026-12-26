ALTER TABLE delivery_grants ADD COLUMN target_version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE delivery_targets ADD COLUMN target_version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE delivery_outbox ADD COLUMN target_version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE delivery_inbox ADD COLUMN target_version INTEGER NOT NULL DEFAULT 0;

-- Prior grants have no redirect watermark. Require review if the target
-- already changed direction before this upgrade.
UPDATE delivery_grants SET target_version=1 WHERE EXISTS (
  SELECT 1 FROM events WHERE session_id=delivery_grants.session_id AND kind='inbox_redirected'
);
CREATE TRIGGER delivery_redirect AFTER INSERT ON events WHEN NEW.kind='inbox_redirected' BEGIN
  UPDATE delivery_grants SET target_version=target_version+1 WHERE session_id=NEW.session_id AND NOT revoked;
  UPDATE events SET payload=json_set(payload,'$.paused',json('true'))
    WHERE session_id=NEW.session_id AND seq IN (
      SELECT seq FROM delivery_inbox WHERE session_id=NEW.session_id AND status='queued'
    );
END;
PRAGMA user_version = 34;
