-- Better Auth, username and passkey. Require a Discord identity even if a
-- future provider or signup path forgets the admission hook.
CREATE TABLE user (
  id TEXT NOT NULL PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL UNIQUE,
  emailVerified INTEGER NOT NULL, image TEXT, createdAt DATE NOT NULL, updatedAt DATE NOT NULL,
  username TEXT UNIQUE, displayUsername TEXT, discordId TEXT NOT NULL UNIQUE,
  suspended INTEGER NOT NULL DEFAULT 0 CHECK(suspended IN (0, 1)),
  recoveryBlocked INTEGER NOT NULL DEFAULT 0 CHECK(recoveryBlocked IN (0, 1))
);

CREATE TABLE session (
  id TEXT NOT NULL PRIMARY KEY, expiresAt DATE NOT NULL, token TEXT NOT NULL UNIQUE,
  createdAt DATE NOT NULL, updatedAt DATE NOT NULL, ipAddress TEXT, userAgent TEXT,
  userId TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE
);
CREATE INDEX session_userId_idx ON session(userId);

CREATE TABLE account (
  id TEXT NOT NULL PRIMARY KEY, accountId TEXT NOT NULL, providerId TEXT NOT NULL,
  userId TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE,
  accessToken TEXT, refreshToken TEXT, idToken TEXT,
  accessTokenExpiresAt DATE, refreshTokenExpiresAt DATE, scope TEXT, password TEXT,
  createdAt DATE NOT NULL, updatedAt DATE NOT NULL,
  UNIQUE(providerId, accountId),
  CHECK(accessToken IS NULL AND refreshToken IS NULL AND idToken IS NULL)
);
CREATE INDEX account_userId_idx ON account(userId);

CREATE TABLE verification (
  id TEXT NOT NULL PRIMARY KEY, identifier TEXT NOT NULL, value TEXT NOT NULL,
  expiresAt DATE NOT NULL, createdAt DATE NOT NULL, updatedAt DATE NOT NULL
);
CREATE INDEX verification_identifier_idx ON verification(identifier);

CREATE TABLE passkey (
  id TEXT NOT NULL PRIMARY KEY, name TEXT, publicKey TEXT NOT NULL,
  userId TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE,
  credentialID TEXT NOT NULL, counter INTEGER NOT NULL, deviceType TEXT NOT NULL,
  backedUp INTEGER NOT NULL, transports TEXT, createdAt DATE, aaguid TEXT
);
CREATE INDEX passkey_userId_idx ON passkey(userId);
CREATE UNIQUE INDEX passkey_credentialID_idx ON passkey(credentialID);

-- A previously issued reset link must not outlast its recovery address.
CREATE TRIGGER invalidate_recovery AFTER UPDATE OF email, recoveryBlocked, suspended ON user
WHEN NEW.email != OLD.email OR NEW.recoveryBlocked OR NEW.suspended
BEGIN DELETE FROM verification WHERE value = NEW.id; END;

CREATE TRIGGER revoke_on_suspension AFTER UPDATE OF suspended ON user
WHEN NEW.suspended
BEGIN DELETE FROM session WHERE userId = NEW.id; END;

CREATE TRIGGER reject_suspended_session BEFORE INSERT ON session
WHEN (SELECT suspended FROM user WHERE id = NEW.userId)
BEGIN SELECT RAISE(ABORT, 'account suspended'); END;
