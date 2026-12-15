-- A client_msg_id is unique only within its scope, the origin of the request
-- (empty without one). Cached answers from the id-only table are dropped.
DROP TABLE IF EXISTS client_messages;
CREATE TABLE client_messages(
  scope TEXT NOT NULL,
  id TEXT NOT NULL,
  response TEXT,
  PRIMARY KEY(scope, id));
PRAGMA user_version=10;
