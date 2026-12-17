-- Existing sessions have no proof of how they authenticated.
ALTER TABLE session ADD COLUMN discordSignIn INTEGER NOT NULL DEFAULT 0 CHECK(discordSignIn IN (0, 1));

-- A subsequent mailbox refresh must not promote an earlier sign-in.
CREATE TRIGGER clear_discord_sign_in AFTER UPDATE OF email, emailVerified, recoveryBlocked ON user
WHEN NEW.email != OLD.email OR NEW.emailVerified != OLD.emailVerified OR NEW.recoveryBlocked != OLD.recoveryBlocked
BEGIN UPDATE session SET discordSignIn = 0 WHERE userId = NEW.id; END;
