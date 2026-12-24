-- NULL denotes an ordinary chat. A bot can have an empty role description.
ALTER TABLE sessions ADD COLUMN bot_instructions TEXT;
PRAGMA user_version = 28;
