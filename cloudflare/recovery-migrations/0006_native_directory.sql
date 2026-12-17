-- Only the linked owner's confirmed public views, never device uploads.
-- The pre-link revision in recovery_enrollments cannot address the object.
CREATE TABLE IF NOT EXISTS native_directory (
  link TEXT NOT NULL REFERENCES recovery_enrollments(link),
  genesis TEXT NOT NULL, account TEXT NOT NULL,
  PRIMARY KEY (link, genesis, account)
);
CREATE INDEX IF NOT EXISTS recovery_owner ON recovery_enrollments(discordId, service);
CREATE TABLE IF NOT EXISTS native_lookup (
  sessionId TEXT PRIMARY KEY NOT NULL REFERENCES native_login(sessionId) ON DELETE CASCADE
);
