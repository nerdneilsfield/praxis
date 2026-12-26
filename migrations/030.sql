-- The empty principal identifies the receiving daemon. Each sending Bot has
-- its own Noise static key. No private key crosses the RPC boundary.
CREATE TABLE delivery_keys(principal TEXT PRIMARY KEY, private BLOB NOT NULL, public TEXT NOT NULL);
CREATE TABLE delivery_grants(
  grant_id TEXT PRIMARY KEY, source_key TEXT NOT NULL, bot_id TEXT NOT NULL,
  session_id TEXT NOT NULL, revoked INTEGER NOT NULL DEFAULT 0);
CREATE TABLE delivery_targets(
  grant_id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, target_key TEXT NOT NULL,
  session_id TEXT NOT NULL, address TEXT NOT NULL);
CREATE TABLE delivery_outbox(
  bot_id TEXT NOT NULL, delivery_id TEXT NOT NULL, grant_id TEXT NOT NULL, text TEXT NOT NULL, depth INTEGER NOT NULL,
  status TEXT NOT NULL DEFAULT 'unconfirmed', receipt TEXT, PRIMARY KEY(bot_id,delivery_id));
CREATE TABLE delivery_inbox(
  source_key TEXT NOT NULL, bot_id TEXT NOT NULL, delivery_id TEXT NOT NULL,
  grant_id TEXT NOT NULL, session_id TEXT NOT NULL, digest TEXT NOT NULL, seq INTEGER NOT NULL,
  turn_id TEXT, status TEXT NOT NULL DEFAULT 'queued', result TEXT,
  PRIMARY KEY(source_key,bot_id,delivery_id));
CREATE INDEX delivery_turn ON delivery_inbox(session_id,turn_id) WHERE status='running';
CREATE INDEX delivery_pending ON delivery_inbox(session_id,seq) WHERE status='queued';

-- Retain the exact turn's receipt even if the session history is later pruned.
CREATE TRIGGER delivery_result AFTER INSERT ON events
WHEN NEW.kind IN ('turn_finished','turn_failed','turn_cancelled') BEGIN
  UPDATE delivery_inbox SET status=substr(NEW.kind,6),
    result=coalesce(NEW.payload->>'text',NEW.payload->>'reason')
    WHERE status='running' AND session_id=NEW.session_id AND turn_id=NEW.turn_id;
END;
CREATE TRIGGER delivery_dismiss AFTER INSERT ON events WHEN NEW.kind='inbox_dismissed' BEGIN
  UPDATE delivery_inbox SET status='cancelled' WHERE status='queued'
    AND session_id=NEW.session_id AND seq=NEW.payload->>'source_seq';
END;
PRAGMA user_version = 32;
