-- Opt-in native sign-in only. Keep the browser session token out of the
-- native app. Redemption clears the code hash; a new login gets a new row.
CREATE TABLE IF NOT EXISTS native_login (
  sessionId TEXT PRIMARY KEY NOT NULL REFERENCES session(id) ON DELETE CASCADE,
  userId TEXT NOT NULL, discordId TEXT NOT NULL,
  service TEXT NOT NULL, redirect TEXT NOT NULL, challenge TEXT NOT NULL,
  digest TEXT UNIQUE, issued REAL NOT NULL DEFAULT (julianday('now'))
);
