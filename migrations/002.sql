-- A request that a channel may deliver twice keeps its id and its first answer.
CREATE TABLE IF NOT EXISTS client_messages(
  id TEXT PRIMARY KEY,
  response TEXT);
PRAGMA user_version=4;
