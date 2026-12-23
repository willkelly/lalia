-- Only the Discord callback can supply eligibility for this particular
-- login. Older sessions and all other sign-in methods have no evidence.
ALTER TABLE session ADD COLUMN discordRole TEXT;
