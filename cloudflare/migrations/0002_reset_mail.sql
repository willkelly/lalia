-- Only password reset requests supply these fields. Better Auth hashes
-- identifiers, so a prefix on identifier cannot distinguish other flows.
ALTER TABLE verification ADD COLUMN resetEmail TEXT;
ALTER TABLE verification ADD COLUMN resetMailboxKey TEXT;
CREATE INDEX verification_value_idx ON verification(value);

CREATE TRIGGER invalidate_unverified AFTER UPDATE OF emailVerified ON user
WHEN NOT NEW.emailVerified
BEGIN DELETE FROM verification WHERE value = NEW.id; END;

-- Keep the rolling budget across token consumption, address changes and
-- reassignment of the mailbox. Never retain the address in the budget.
CREATE TABLE resetMail (mailboxKey TEXT NOT NULL, issuedAt INTEGER NOT NULL);
CREATE INDEX resetMail_mailboxKey_idx ON resetMail(mailboxKey);
CREATE INDEX resetMail_issuedAt_idx ON resetMail(issuedAt);

-- D1 serializes the entire INSERT, including this trigger. IGNORE returns
-- no row to Better Auth's INSERT ... RETURNING, vetoing mail without
-- changing the response. Also honor active links issued before migration.
CREATE TRIGGER limit_reset_mail BEFORE INSERT ON verification
WHEN NEW.resetEmail IS NOT NULL
BEGIN
  SELECT RAISE(IGNORE) WHERE NOT EXISTS (
    SELECT 1 FROM user WHERE id = NEW.value AND email = NEW.resetEmail
      AND emailVerified AND NOT recoveryBlocked AND NOT suspended
  );
  DELETE FROM verification WHERE value = NEW.value AND julianday(expiresAt) < julianday('now');
  SELECT RAISE(IGNORE) WHERE EXISTS (SELECT 1 FROM verification WHERE value = NEW.value);
  DELETE FROM resetMail WHERE issuedAt <= unixepoch() - 86400;
  SELECT RAISE(IGNORE) WHERE (SELECT count(*) FROM resetMail WHERE mailboxKey = NEW.resetMailboxKey) >= 3;
  INSERT INTO resetMail (mailboxKey, issuedAt) VALUES (NEW.resetMailboxKey, unixepoch());
END;
