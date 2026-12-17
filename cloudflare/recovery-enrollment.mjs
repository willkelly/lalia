import { isId, verifySignature } from "./proof.mjs";
import { applyOperation } from "./recovery-coordinator.mjs";

function first(db, sql, ...args) {
  const statement = db.prepare(sql);
  return db.batch ? statement.bind(...args).first() : statement.get(...args);
}

// login comes from Better Auth's authenticated getSession, never request
// JSON. Snapshot its identifiers, then check the actual sign-in and provider
// association at the instant each conditional write consumes the login.
function identity(login) {
  const { user, session } = login ?? {};
  if (typeof user?.id !== "string" || !user.id || typeof session?.id !== "string" || !session.id
      || session.userId !== user.id || typeof user.discordId !== "string"
      || !/^[1-9][0-9]{0,19}$/.test(user.discordId)) return null;
  return [user.id, session.id, user.discordId];
}

const live = `SELECT s.id, u.discordId,
    min(unixepoch(s.expiresAt), unixepoch(s.createdAt) + 600) * 1000 AS deadline
  FROM session s JOIN user u ON u.id = s.userId
  JOIN account a ON a.userId = u.id AND a.providerId = 'discord' AND a.accountId = u.discordId
  WHERE u.id = ? AND s.id = ? AND u.discordId = ? AND u.suspended = 0 AND s.discordSignIn = 1
    AND julianday(s.expiresAt) > julianday('now')
    AND julianday(s.createdAt) <= julianday('now')
    AND julianday(s.createdAt) > julianday('now', '-10 minutes')`;

// The only registered native client is Lalia for Linux. The port is
// ephemeral; the literal loopback host, scheme and callback path are not.
function callback(redirect) {
  if (typeof redirect !== "string") return false;
  const match = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{3,4})\/lalia$/.exec(redirect);
  return match && +match[1] >= 1024 && +match[1] <= 65535;
}

const base64url = bytes => bytes.toBase64({ alphabet: "base64url", omitPadding: true });
const sha256 = async text => new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));
const token = value => typeof value === "string" && /^[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$/.test(value);

export async function authorizeNative(db, service, login, body) {
  const owner = identity(login);
  const { redirect_uri, code_challenge, code_challenge_method } = body;
  if (!owner || !isId(service) || !callback(redirect_uri) || !token(code_challenge)
      || code_challenge_method !== "S256") return null;
  const code = base64url(crypto.getRandomValues(new Uint8Array(32)));
  const issued = await first(db, `INSERT INTO native_login
      (sessionId, userId, discordId, service, redirect, challenge, digest)
    SELECT l.id, ?, l.discordId, ?, ?, ?, ? FROM (${live}) l
    WHERE NOT EXISTS (SELECT 1 FROM recovery_logins WHERE sessionId = l.id)
    ON CONFLICT DO NOTHING RETURNING 1 AS issued`,
  owner[0], service, redirect_uri, code_challenge, (await sha256(code)).toHex(), ...owner);
  return issued ? { code } : null;
}

const nativeMatch = `digest = ? AND service = ? AND redirect = ? AND challenge = ?
  AND issued <= julianday('now') AND issued > julianday('now', '-1 minute')`;

async function nativeProof(service, { code, code_verifier, redirect_uri }) {
  if (!isId(service) || !token(code) || !callback(redirect_uri)
      || typeof code_verifier !== "string" || !/^[a-zA-Z0-9._~-]{43,128}$/.test(code_verifier)) return null;
  const [digest, challenge] = await Promise.all([sha256(code), sha256(code_verifier)]);
  return [digest.toHex(), service, redirect_uri, base64url(challenge)];
}

function nativeIdentity(row) {
  return { user: { id: row.userId, discordId: row.discordId }, session: { id: row.sessionId, userId: row.userId } };
}

export async function redeemNative(db, service, body) {
  const proof = await nativeProof(service, body);
  if (!proof) return null;
  const row = await first(db, `UPDATE native_login SET digest = NULL WHERE ${nativeMatch}
    RETURNING userId, sessionId, discordId`, ...proof);
  // The issuer rechecks the live session, provider and linked identity.
  return row ? nativeIdentity(row) : null;
}

// This is a routing hint, never an authorization. After a failed write,
// repeating the owner's authenticated upload repairs the index.
export async function indexDirectory(db, { network, account, enrollment }) {
  await first(db, `INSERT INTO native_directory(link, genesis, account)
    VALUES (?, ?, ?) ON CONFLICT DO NOTHING RETURNING 1`, enrollment.link, network, account);
}

export async function locateNative(db, service, body) {
  const proof = await nativeProof(service, body);
  if (!proof) return null;
  const lookup = await first(db, `INSERT INTO native_lookup(sessionId)
    SELECT sessionId FROM native_login WHERE ${nativeMatch}
    ON CONFLICT DO NOTHING RETURNING sessionId`, ...proof);
  if (!lookup) return null;
  // Never pick a network by insertion order. The object separately
  // checks the session, enrollment and membership against its saved tip.
  const row = await first(db, `SELECT n.userId, n.sessionId, n.discordId, d.genesis AS network, d.account, count(*) AS matches
    FROM native_login n JOIN recovery_enrollments e ON e.discordId = n.discordId AND e.service = n.service
    JOIN native_directory d ON d.link = e.link
    WHERE n.sessionId = ? AND n.digest IS NOT NULL
      AND NOT EXISTS (SELECT 1 FROM recovery_logins WHERE sessionId = n.sessionId)
    GROUP BY n.sessionId`, lookup.sessionId);
  if (!row) return null;
  const login = nativeIdentity(row);
  if (row.matches > 1) {
    return await first(db, live, ...identity(login)) ? { multiple: true } : null;
  }
  return { login, network: row.network, account: row.account };
}

function message(label, ...fields) {
  return new Uint8Array([
    ...new TextEncoder().encode(`lalia/recovery/${label}\0`),
    ...Uint8Array.fromHex(fields.join("")),
  ]);
}

// Check the independent pin before any DB access, even on retries.
export async function sign(pin, privateKey, bytes) {
  const signature = new Uint8Array(await crypto.subtle.sign("Ed25519", privateKey, bytes)).toHex();
  if (!await verifySignature(pin, signature, bytes)) throw new Error("Wrong recovery service key");
  return signature;
}

const freshChallenge = `issuedAt <= julianday('now') AND issuedAt > julianday('now', '-10 minutes')`;

/**
 * Issue {service, nonce, signature} for the authenticated Better Auth login
 * or return null. Supply the independently configured service pin and private
 * Ed25519 CryptoKey. Only the signup client gets this challenge. Concurrent
 * calls and retries return the same challenge without extending its lifetime.
 * Both challenge and login must be less than ten minutes old at enrollment.
 */
export async function challengeRecovery(db, pin, privateKey, login) {
  const owner = identity(login);
  if (!owner || !isId(pin)) return null;
  const nonce = crypto.getRandomValues(new Uint8Array(32)).toHex();
  const signature = await sign(pin, privateKey, message("challenge", pin, nonce));
  const row = await first(db, `INSERT INTO recovery_challenges(sessionId, discordId, service, nonce, signature)
    SELECT l.id, l.discordId, ?, ?, ? FROM (${live}) l
    WHERE NOT EXISTS (SELECT 1 FROM recovery_logins WHERE sessionId = l.id)
    ON CONFLICT(sessionId) DO UPDATE SET sessionId = excluded.sessionId
      WHERE discordId = excluded.discordId AND service = excluded.service AND ${freshChallenge}
    RETURNING nonce, signature`, pin, nonce, signature, ...owner);
  if (!row || !isId(row.nonce)
      || !await verifySignature(pin, row.signature, message("challenge", pin, row.nonce))) return null;
  return { service: pin, nonce: row.nonce, signature: row.signature };
}

const availableChallenge = `FROM (${live}) l
  JOIN recovery_challenges c ON c.sessionId = l.id AND c.discordId = l.discordId
  WHERE c.service = ? AND c.nonce = ? AND ${freshChallenge}
    AND NOT EXISTS (SELECT 1 FROM recovery_logins WHERE sessionId = l.id)`;

/** The proven network/root is already linked to a different Discord identity. */
export class AlreadyLinkedToDifferentDiscordError extends Error {}

/**
 * Enroll parsed signup JSON for the same authenticated login that obtained
 * the challenge. The client signs both the nonce and its own random link.
 * Returns just the public receipt. Throws AlreadyLinkedToDifferentDiscordError
 * only for an otherwise valid new signup with a different Discord identity.
 * Invalid input and other conflicts return null.
 * A fresh login of the same Discord identity may retrieve a lost receipt
 * with the exact original signed request or a renewal of the same draft
 * signed for this login's fresh challenge. This also spends the new login.
 * Configuration, storage and signing failures throw.
 */
export async function enrollRecovery(db, pin, privateKey, login, body) {
  const owner = identity(login);
  const keys = ["network", "root", "revision", "service", "nonce", "link", "signature"];
  if (!owner || !body || typeof body !== "object" || Array.isArray(body)
      || Object.keys(body).length !== keys.length || !keys.every(k => Object.hasOwn(body, k))) return null;
  const { network, root, revision, service, nonce, link, signature: proof } = body;
  const fields = [network, root, revision, service];
  if (![...fields, nonce, link].every(isId) || service !== pin || service === root || nonce === link
      || !await verifySignature(root, proof, message("enroll", ...fields, nonce, link))) return null;
  const bytes = message("enrolled", ...fields, link);
  const signature = await sign(pin, privateKey, bytes);

  // Consume the challenge (unique nonce) and the login (signup trigger)
  // together. A collision on the client's link is an ordinary rejection.
  const created = await first(db, `INSERT INTO recovery_enrollments
      (network, root, revision, service, nonce, proof, link, signature, discordId, sessionId)
    SELECT ?, ?, ?, c.service, c.nonce, ?, ?, ?, l.discordId, l.id ${availableChallenge}
    ON CONFLICT DO NOTHING RETURNING link`,
    network, root, revision, proof, link, signature, ...owner, service, nonce);
  if (created) return { network, root, revision, service, link, signature };

  // A renewal can race a successful signup whose reply was lost. Accept
  // only the identical receipt fields, never update the original mapping.
  // The no-op update distinguishes a repeat from a login spent elsewhere.
  const retry = await first(db, `INSERT INTO recovery_logins(sessionId, link, kind, binding)
    SELECT l.id, e.link, 'enroll', e.revision FROM (${live}) l
    JOIN recovery_enrollments e ON e.discordId = l.discordId
    WHERE e.network = ? AND e.root = ? AND e.revision = ? AND e.service = ?
      AND e.link = ? AND ((e.nonce = ? AND e.proof = ?) OR EXISTS (
        SELECT 1 FROM recovery_challenges c WHERE c.sessionId = l.id
          AND c.discordId = l.discordId AND c.service = e.service AND c.nonce = ?
          AND ${freshChallenge}))
    ON CONFLICT(sessionId) DO UPDATE SET sessionId = excluded.sessionId
      WHERE recovery_logins.kind = 'enroll' AND recovery_logins.link = excluded.link
    RETURNING (SELECT signature FROM recovery_enrollments
      WHERE link = recovery_logins.link) AS signature`, ...owner, ...fields, link, nonce, proof, nonce);
  if (retry) {
    if (!await verifySignature(pin, retry.signature, bytes)) return null;
    return { network, root, revision, service, link, signature: retry.signature };
  }

  // Recheck eligibility and rule out every other uniqueness conflict in
  // the same snapshot. A copied proof alone must not reveal a prior link.
  const conflict = await first(db, `SELECT c.signature ${availableChallenge}
    AND NOT EXISTS (SELECT 1 FROM recovery_enrollments WHERE nonce = c.nonce OR link = ?)
    AND EXISTS (SELECT 1 FROM recovery_enrollments
      WHERE network = ? AND root = ? AND service = c.service AND discordId != l.discordId)`,
    ...owner, service, nonce, link, network, root);
  if (conflict && await verifySignature(pin, conflict.signature, message("challenge", pin, nonce))) {
    throw new AlreadyLinkedToDifferentDiscordError();
  }
  return null;
}

// The request binding is common to all phases, so record the phase and the
// actual actor too. A digest may have many authenticated retries, but must
// never switch links, even between two accounts of the same Discord user.
async function consume(db, owner, enrollment, event) {
  const { service, link, revision } = enrollment;
  const { kind, binding, device } = event;
  return first(db, `INSERT INTO recovery_logins(sessionId, link, kind, binding, device)
    SELECT l.id, e.link, ?, ?, ? FROM (${live}) l
    JOIN recovery_enrollments e ON e.discordId = l.discordId
    WHERE e.service = ? AND e.link = ? AND e.revision = ?
      AND NOT EXISTS (SELECT 1 FROM recovery_logins
        WHERE binding = ? AND kind != 'enroll' AND link != e.link)
    ON CONFLICT(sessionId) DO NOTHING RETURNING 1 AS matched`,
    kind, binding, device, ...owner, service, link, revision, binding);
}

// Obtain the enrollment from a service-verified directory, not the client.
export async function knownEnrollment(db, { service, link, revision }) {
  if (![service, link, revision].every(isId)) return false;
  return !!await first(db, `SELECT 1 FROM recovery_enrollments
    WHERE service = ? AND link = ? AND revision = ?`, service, link, revision);
}

// Read-only catch-up neither spends nor extends a fresh Discord login.
export async function matchesEnrollment(db, login, { service, link, revision }) {
  const owner = identity(login);
  if (!owner || ![service, link, revision].every(isId)) return false;
  return !!await first(db, `SELECT 1 FROM (${live}) l
    JOIN recovery_enrollments e ON e.discordId = l.discordId
    WHERE e.service = ? AND e.link = ? AND e.revision = ?`, ...owner, service, link, revision);
}

// The index is a cheap prefilter only. The final write binds the enrollment
// from the signed directory, and competes with signup and replacement for
// the same login. A fresh login must also use a fresh attempt.
export async function deviceLogin(db, login, { service, link, revision }) {
  const owner = identity(login);
  if (!owner || ![service, link, revision].every(isId)) return null;
  const linked = `FROM (${live}) l
    JOIN recovery_enrollments e ON e.discordId = l.discordId
    WHERE e.service = ? AND e.link = ? AND e.revision = ?
      AND NOT EXISTS (SELECT 1 FROM recovery_logins WHERE sessionId = l.id)`;
  const args = [...owner, service, link, revision];
  const row = await first(db, `SELECT l.deadline ${linked}`, ...args);
  if (!Number.isSafeInteger(row?.deadline)) return null;
  return {
    deadline: row.deadline,
    async spend(view, attempt, device, expires) {
      const enrollment = view.enrollment;
      if (enrollment.service !== service || enrollment.link !== link || enrollment.revision !== revision
          || ![view.account, attempt, device].every(isId)) return false;
      const binding = view.account + attempt;
      return !!await first(db, `INSERT INTO recovery_logins(sessionId, link, kind, binding, device)
        SELECT l.id, e.link, 'sign_in', ?, ? ${linked}
          AND l.deadline >= ? AND julianday('now') < julianday(? / 1000.0, 'unixepoch')
          AND NOT EXISTS (SELECT 1 FROM recovery_logins WHERE binding = ? AND kind = 'sign_in')
        ON CONFLICT(sessionId) DO NOTHING RETURNING 1 AS spent`,
      binding, device, ...args, expires, expires, binding);
    },
  };
}

/**
 * Like applyOperation, for begin, finalize and signed-in-device cancellation.
 * trusted additionally supplies db, login (as above) and enrollment
 * {service, link, revision} from the independently verified initial account
 * of this roster member. Never take that association from the operation.
 * The signup network ID and pre-link revision are NOT the request's genesis
 * and current account revision. Use applyOperation directly for old-code cancel.
 *
 * D1 consumption precedes the separate RecoveryStore commit. Even if the
 * policy rejects the event or that commit fails, retry with another login.
 */
export async function applyDiscordOperation(store, pin, body, trusted) {
  const { db, login, enrollment, certified, now } = trusted ?? {};
  const owner = identity(login);
  const { service, link, revision } = enrollment ?? {};
  if (!owner || ![service, link, revision].every(isId) || service !== pin
      || body?.by === "old_code") return null;
  // Only the coordinator's verified event reaches the login gate. The real
  // store never sees a positive match until the conditional write succeeds.
  const gated = {
    pending: request => store.pending(request),
    async apply(event) {
      if (!await consume(db, owner, { service, link, revision }, event)) return null;
      return store.apply(event);
    },
  };
  return applyOperation(gated, pin, body, { certified, now, fresh_discord_match: true });
}
