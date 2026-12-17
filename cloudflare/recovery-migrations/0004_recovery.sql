-- Opt-in only, after 0003. Private to the auth DB. Deleting a session or user must neither
-- release a login for reuse nor free an account for re-enrollment.
CREATE TABLE IF NOT EXISTS recovery_challenges (
  sessionId TEXT NOT NULL PRIMARY KEY, discordId TEXT NOT NULL,
  service TEXT NOT NULL, nonce TEXT NOT NULL UNIQUE, signature TEXT NOT NULL,
  issuedAt REAL NOT NULL DEFAULT (julianday('now'))
);

CREATE TABLE IF NOT EXISTS recovery_enrollments (
  network TEXT NOT NULL, root TEXT NOT NULL, revision TEXT NOT NULL,
  service TEXT NOT NULL, proof TEXT NOT NULL,
  nonce TEXT NOT NULL UNIQUE REFERENCES recovery_challenges(nonce),
  link TEXT NOT NULL UNIQUE, signature TEXT NOT NULL,
  discordId TEXT NOT NULL, sessionId TEXT NOT NULL,
  PRIMARY KEY (network, root)
);

CREATE TABLE IF NOT EXISTS recovery_logins (
  sessionId TEXT NOT NULL PRIMARY KEY,
  link TEXT NOT NULL REFERENCES recovery_enrollments(link),
  kind TEXT NOT NULL, binding TEXT NOT NULL, device TEXT
);
CREATE INDEX IF NOT EXISTS recovery_binding ON recovery_logins(binding);

CREATE TRIGGER IF NOT EXISTS recovery_signup AFTER INSERT ON recovery_enrollments
BEGIN
  INSERT INTO recovery_logins(sessionId, link, kind, binding)
    VALUES (NEW.sessionId, NEW.link, 'enroll', NEW.revision);
END;
