import { json, readJson } from "./http.mjs";
import { passwordProblem } from "./password.mjs";
import { cancelAccountCodes } from "./registry-client.mjs";

async function batch(db, statements) {
  if (db.batch) {
    const results = await db.batch(statements.map(([sql, ...args]) => db.prepare(sql).bind(...args)));
    return results[0].meta.changes;
  }
  // Node's DatabaseSync, used by the account tests.
  db.exec("BEGIN IMMEDIATE");
  try {
    const results = statements.map(([sql, ...args]) => db.prepare(sql).run(...args));
    db.exec("COMMIT");
    return results[0].changes;
  } catch (error) {
    db.exec("ROLLBACK");
    throw error;
  }
}

const failed = () => json(400, { message: "Could not add sign-in. Check your username or sign in again." });

export async function savePassword(request, env, ctx, auth, { user, session }) {
  const { username, newPassword, replace = false } = await readJson(request, 4096).catch(() => null) ?? {};
  if (!user.emailVerified || user.recoveryBlocked || (!replace && (!env.EMAIL || !env.RESET_FROM))) {
    return json(403, { message: "Password sign-in needs a verified recovery email." });
  }
  if (replace && !session.discordSignIn) {
    return json(403, { message: "Sign in with Discord again to change your password." });
  }
  if (typeof replace !== "boolean" || (replace ? username !== undefined : typeof username !== "string")) {
    return failed();
  }
  const message = passwordProblem(newPassword);
  if (message) return json(400, { message });
  const { password, generateId, internalAdapter } = await auth.$context;
  const credential = await internalAdapter.findCredentialAccount(user.id);
  const conflict = () => json(409, { message: "Password settings changed. Reload and sign in again." });
  if (replace ? !credential?.password || !user.username : credential) return conflict();

  // Recheck the live, owner-bound session and mailbox after hashing, in
  // the same transaction as the write. Only replacement requires Discord.
  const owner = `SELECT u.id FROM user u JOIN session s ON s.userId = u.id
    WHERE u.id = ? AND u.discordId = ? AND u.email = ? AND u.emailVerified = 1
      AND u.recoveryBlocked = 0 AND u.suspended = 0 AND s.id = ?
      AND julianday(s.expiresAt) > julianday('now')
      AND julianday(s.createdAt) > julianday('now', '-10 minutes')
      AND julianday(s.createdAt) <= julianday('now')`;
  const identity = [user.id, user.discordId, user.email, session.id];
  try {
    if (!replace) {
      const { available } = await auth.api.isUsernameAvailable({ body: { username } });
      if (!available && user.username !== username.toLowerCase()) return failed();
    }
    const hash = await password.hash(newPassword);
    const now = new Date().toISOString();
    // A stale enrollment aborts on NULL userId; a stale replacement
    // matches no row. Never upsert a credential or rename on replacement.
    const write = replace ? [
      [`UPDATE account SET password = ?, updatedAt = ?
        WHERE providerId = 'credential' AND accountId = ? AND id = ? AND password = ?
          AND userId = (${owner} AND s.discordSignIn = 1 AND u.username = ?)`,
        hash, now, user.id, credential.id, credential.password, ...identity, user.username],
    ] : [
      [`UPDATE user SET username = ?, displayUsername = ?, updatedAt = ? WHERE id = ?`,
        username.toLowerCase(), username, now, user.id],
      [`INSERT INTO account (id, accountId, providerId, userId, password, createdAt, updatedAt)
        VALUES (?, ?, 'credential', (${owner} AND NOT EXISTS (
          SELECT 1 FROM account WHERE userId = u.id AND providerId = 'credential'
        )), ?, ?, ?)`,
        generateId({ model: "account" }), user.id, ...identity, hash, now, now],
    ];
    // The freshly salted hash identifies this write. A losing request
    // cannot invalidate the winner's session or a newly issued link.
    const written = `SELECT userId FROM account WHERE providerId = 'credential'
      AND accountId = ? AND userId = accountId AND password = ?`;
    const changed = await batch(auth.options.database, [
      ...write,
      [`DELETE FROM session WHERE userId = (${written}) AND id != ?`, user.id, hash, session.id],
      [`DELETE FROM verification WHERE value = (${written})`, user.id, hash],
    ]);
    if (!changed) return conflict();
  } catch {
    return replace ? conflict() : failed();
  }
  const failure = await cancelAccountCodes(ctx, env.PUBLIC_ORIGIN, user,
    replace ? "Password changed." : "Password sign-in added.");
  if (failure) return json(409, failure);
  return json(200, { status: "ready" });
}
