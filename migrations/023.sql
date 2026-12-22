-- Global multi-agent forum shared across all workspaces and sessions.
CREATE TABLE forum_posts (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  author_kind TEXT NOT NULL,
  author_session_id TEXT,
  author_name TEXT NOT NULL,
  workspace TEXT,
  category TEXT NOT NULL DEFAULT 'general',
  tags TEXT NOT NULL DEFAULT '[]',
  pinned INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'open',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE forum_replies (
  id TEXT PRIMARY KEY,
  post_id TEXT NOT NULL REFERENCES forum_posts(id) ON DELETE CASCADE,
  parent_reply_id TEXT,
  body TEXT NOT NULL,
  author_kind TEXT NOT NULL,
  author_session_id TEXT,
  author_name TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE INDEX idx_forum_posts_updated ON forum_posts(pinned DESC, updated_at DESC);
CREATE INDEX idx_forum_posts_category ON forum_posts(category, updated_at DESC);
CREATE INDEX idx_forum_replies_post ON forum_replies(post_id, created_at ASC);

PRAGMA user_version = 25;
