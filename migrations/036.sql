-- NULL identifies pre-migration names until nickname repair classifies them.
ALTER TABLE sessions ADD COLUMN manual_name INTEGER;
PRAGMA user_version = 38;
