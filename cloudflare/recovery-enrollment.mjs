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

const live = `SELECT s.id, u.discordId, s.discordRole,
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

export async function invitationDigest(value) {
  return token(value) ? (await sha256(value)).toHex() : null;
}

// Bind browser consent to the configured network and the specific link
// without storing either the link or a new bearer credential in D1.
function codeDigest(code, consent) {
  if (!consent) return sha256(code);
  if (consent.service_account) return sha256(`lalia/service\0${consent.network}${consent.service_account}${code}`);
  return sha256(`lalia/invite\0${consent.network}${consent.digest}${code}`);
}

export async function authorizeNative(db, service, login, body, consent) {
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
  owner[0], service, redirect_uri, code_challenge, (await codeDigest(code, consent)).toHex(), ...owner);
  return issued ? { code } : null;
}

const nativeMatch = `digest = ? AND service = ? AND redirect = ? AND challenge = ?
  AND issued <= julianday('now') AND issued > julianday('now', '-1 minute')`;

async function nativeProof(service, { code, code_verifier, redirect_uri }, consent) {
  if (!isId(service) || !token(code) || !callback(redirect_uri)
      || typeof code_verifier !== "string" || !/^[a-zA-Z0-9._~-]{43,128}$/.test(code_verifier)) return null;
  const [digest, challenge] = await Promise.all([codeDigest(code, consent), sha256(code_verifier)]);
  return [digest.toHex(), service, redirect_uri, base64url(challenge)];
}

function nativeIdentity(row) {
  return { user: { id: row.userId, discordId: row.discordId }, session: { id: row.sessionId, userId: row.userId } };
}

export async function redeemNative(db, service, body, consent) {
  const proof = await nativeProof(service, body, consent);
  if (!proof) return null;
  const row = await first(db, `UPDATE native_login SET digest = NULL WHERE ${nativeMatch}
    RETURNING userId, sessionId, discordId`, ...proof);
  // The issuer rechecks the live session, provider and linked identity.
  return row ? nativeIdentity(row) : null;
}

// This is a routing hint, never an authorization. After a failed write,
// repeating the owner's authenticated upload repairs the index.
export async function indexDirectory(db, { network, account, enrollment, capabilities }) {
  const table = capabilities ? "service_directory" : "native_directory";
  await first(db, `INSERT INTO ${table}(link, genesis, account)
    VALUES (?, ?, ?) ON CONFLICT DO NOTHING RETURNING 1`, enrollment.link, network, account);
}

// As for native lookup, each routed object independently verifies the
// enrollment. Page by stable IDs; never pick a network for the user.
export async function linkedAccounts(db, service, login, after, includeServices = false) {
  const owner = identity(login);
  if (!owner || !isId(service) || (after !== "" && !/^[0-9a-f]{128}$/.test(after))) return null;
  const row = await first(db, `SELECT (SELECT json_group_array(json_object('network', genesis, 'account', account))
    FROM (SELECT DISTINCT d.genesis, d.account FROM recovery_enrollments e
      JOIN (SELECT link, genesis, account FROM native_directory
        ${includeServices ? "UNION ALL SELECT link, genesis, account FROM service_directory" : ""}) d ON d.link = e.link
      WHERE e.discordId = l.discordId AND e.service = ? AND d.genesis || d.account > ?
      ORDER BY d.genesis, d.account LIMIT 33)) AS routes FROM (${live}) l`, service, after, ...owner);
  if (!row) return null;
  const routes = JSON.parse(row.routes);
  const accounts = routes.slice(0, 32);
  const last = accounts.at(-1);
  return { accounts, after: routes.length > 32 ? last.network + last.account : null };
}

// Reserve before publishing, including devices already cut on first
// confirmation. A failed object commit leaves a route but no permission.
export async function reserveRelay(db, { network, account, enrollment, relay, relay_cuts }, previous) {
  const endpoints = Object.keys(relay ?? {}).filter(key => !Object.hasOwn(previous?.relay ?? {}, key));
  if (endpoints.length) {
    await first(db, `INSERT INTO relay_directory(endpoint, genesis, account, link)
      SELECT value, ?, ?, ? FROM json_each(?) WHERE true ON CONFLICT DO NOTHING`,
    network, account, enrollment.link, JSON.stringify(endpoints));
  }
  // A removal covers even devices added in an independent view. Route
  // by revision, and reserve the historical endpoints this observer saw
  // in case their own object never received a directory.
  const cuts = Object.entries(relay_cuts ?? {}).filter(([id, cut]) =>
    previous?.relay_cuts?.[id]?.endpoints.length !== cut.endpoints.length);
  if (!cuts.length) return;
  const changes = JSON.stringify(Object.fromEntries(cuts));
  await first(db, `INSERT INTO relay_removals(genesis, account, observer)
    SELECT ?, key, ? FROM json_each(?) WHERE true ON CONFLICT DO NOTHING`, network, account, changes);
  await first(db, `INSERT INTO relay_directory(endpoint, genesis, account, link)
    SELECT endpoint.value, ?, cut.key, e.link FROM json_each(?) cut
    JOIN recovery_enrollments e ON e.link = json_extract(cut.value, '$.link') AND e.service = ?
    JOIN json_each(cut.value, '$.endpoints') endpoint WHERE true ON CONFLICT DO NOTHING`,
  network, changes, enrollment.service);
}

// A historical mapping prevents fallback to a superseded registration.
// Check all claims before filtering by owner or service, so a suspension
// cannot silently move a disputed endpoint to a different account.
export async function relayRoute(db, service, endpoint) {
  const row = await first(db, `SELECT count(*) AS claims, r.genesis AS network, r.account, r.link,
      e.revision, e.service, u.suspended, a.userId,
      (SELECT json_group_array(observer) FROM relay_removals
        WHERE genesis = r.genesis AND account = r.account) AS observers
    FROM relay_directory r
    LEFT JOIN recovery_enrollments e ON e.link = r.link
    LEFT JOIN user u ON u.discordId = e.discordId
    LEFT JOIN account a ON a.userId = u.id AND a.providerId = 'discord' AND a.accountId = u.discordId
    WHERE r.endpoint = ?`, endpoint);
  if (row.claims === 0) return null;
  if (row.claims !== 1 || row.service !== service || row.suspended !== 0 || !row.userId
      || ![row.network, row.account, row.link, row.revision].every(isId)) return false;
  const route = { network: row.network, account: row.account, link: row.link, revision: row.revision, endpoint };
  const observers = JSON.parse(row.observers);
  return observers.length ? { ...route, observers } : route;
}

export async function locateNative(db, service, body, admission, consent) {
  const proof = await nativeProof(service, body, consent);
  if (!proof) return null;
  const lookup = await first(db, `INSERT INTO native_lookup(sessionId)
    SELECT sessionId FROM native_login WHERE ${nativeMatch}
    ON CONFLICT DO NOTHING RETURNING sessionId`, ...proof);
  if (!lookup) return null;
  // An invitation may be a founder-approved return. Its existing route
  // must not silently turn an invitation into a device sign-in.
  // Never pick a network by insertion order. The object separately
  // checks the session, enrollment and membership against its saved tip.
  const signup = body.signup === true && !!admission;
  const row = !consent && !signup && await first(db, `SELECT n.userId, n.sessionId, n.discordId, d.genesis AS network, d.account,
      count(*) AS matches, count(DISTINCT d.genesis) AS networks
    FROM native_login n JOIN recovery_enrollments e ON e.discordId = n.discordId AND e.service = n.service
    JOIN native_directory d ON d.link = e.link
    WHERE n.sessionId = ? AND n.digest IS NOT NULL
      AND NOT EXISTS (SELECT 1 FROM recovery_logins WHERE sessionId = n.sessionId)
    GROUP BY n.sessionId`, lookup.sessionId);
  if (!row) {
    if (!admission) return null;
    const pending = await first(db, `SELECT userId, sessionId, discordId FROM native_login
      WHERE sessionId = ? AND digest IS NOT NULL`, lookup.sessionId);
    const login = pending && nativeIdentity(pending);
    // On registration the founder distinguishes first signup from a
    // removed owner. Only the former can receive an automatic offer.
    if (login && isId(consent?.service_account)) {
      return { login, network: consent.network, account: consent.service_account };
    }
    return login && (consent || signup || await eligibleDiscord(db, login, admission)) ? { login, offer: true } : null;
  }
  const login = nativeIdentity(row);
  if (row.matches > 1) {
    if (!await first(db, live, ...identity(login))) return null;
    if (row.networks === 1 && admission?.DISCORD_ADMISSION?.split(":")[0] === row.network) {
      // An older account remains indexed after readmission. Ask the
      // founder to distinguish a signed return from genuine ambiguity.
      const page = await linkedAccounts(db, service, login, "");
      if (page && !page.after && page.accounts.length === row.matches
          && page.accounts.every(entry => entry.network === row.network)) {
        return { login, candidates: page.accounts.map(entry => entry.account) };
      }
    }
    return { multiple: true };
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
// the same login.
export function deviceLogin(db, login, enrollment, request, founder) {
  return founder === undefined ? linkedLogin(db, login, enrollment, "sign_in", request)
    : serviceLogin(db, login, enrollment, "sign_in", request, founder);
}

// Both enrollments must belong to the same live Discord identity, at
// preflight and again inside the conditional login spend.
function serviceLogin(db, login, enrollment, kind, request, founder) {
  if (!isId(founder) || founder === enrollment.link) return null;
  return linkedLogin(db, login, enrollment, kind, request, `AND EXISTS (
    SELECT 1 FROM recovery_enrollments f WHERE f.link = ? AND f.service = e.service
      AND f.network = e.network AND f.discordId = l.discordId)`, [founder]);
}

// The browser generates a fresh history key for each reviewed removal.
// Bind this attempt to the exact verified cut (including the wraps).
export function removalLogin(db, login, enrollment, request) {
  return linkedLogin(db, login, enrollment, "revoke_device",
    { account: request.account, attempt: request.public });
}

export async function placementLogin(db, login, enrollment, { network, account, tip, devices }) {
  const attempt = (await sha256(`lalia/placement\0${network}${account}${tip}${devices.join("")}`)).toHex();
  return linkedLogin(db, login, enrollment, "placement", { account, attempt });
}

function discordScope(env) {
  const scope = [env.DISCORD_GUILD_ID, env.DISCORD_ROLE_ID];
  return scope.every(id => typeof id === "string" && /^[1-9][0-9]{0,19}$/.test(id)) ? scope : null;
}

const hasRole = "l.discordRole = l.discordId || ':' || ? || ':' || ?";

export async function eligibleDiscord(db, login, env) {
  const owner = identity(login), scope = discordScope(env);
  return !!(owner && scope && await first(db, `SELECT 1 FROM (${live}) l WHERE ${hasRole}
    AND NOT EXISTS (SELECT 1 FROM recovery_logins WHERE sessionId = l.id)`, ...owner, ...scope));
}

export async function freshDiscord(db, login) {
  const owner = identity(login);
  return !!(owner && await first(db, `SELECT 1 FROM (${live}) l WHERE
    NOT EXISTS (SELECT 1 FROM recovery_logins WHERE sessionId = l.id)`, ...owner));
}

// The issuer supplies every historical link under this service from the
// verified directory. A new signup must not bypass an earlier account cut.
export async function automaticLogin(db, login, guest, env) {
  const scope = discordScope(env);
  if (!scope || guest.previous_link !== undefined) return null;
  return admissionLogin(db, login, guest, scope);
}

export function invitedLogin(db, login, guest) {
  if (guest.service_owner !== undefined) {
    if (guest.previous_link !== undefined || guest.prior_links !== undefined) return null;
    return serviceLogin(db, login, guest.enrollment, "admit", guest, guest.service_owner);
  }
  return admissionLogin(db, login, guest, null);
}

function admissionLogin(db, login, guest, role) {
  const { enrollment, prior_links: prior, previous_link: previous } = guest;
  if (!Array.isArray(prior) || !prior.length || !prior.every(isId)
      || (previous !== undefined && (!isId(previous) || previous === enrollment.link))) return null;
  // Both checks run again in the conditional INSERT, after verification.
  // Only a founder-bound return supplies a predecessor. In that case
  // `prior` covers all uncut members, including suspended ones.
  const condition = `AND NOT EXISTS (SELECT 1 FROM recovery_enrollments prior
      WHERE prior.discordId = l.discordId AND prior.service = e.service
        AND prior.link IN (SELECT value FROM json_each(?)))
    ${role ? `AND ${hasRole}` : ""}
    ${previous ? `AND EXISTS (SELECT 1 FROM recovery_enrollments old
      WHERE old.discordId = l.discordId AND old.service = e.service AND old.link = ?)` : ""}`;
  return linkedLogin(db, login, enrollment, "admit", guest, condition,
    [JSON.stringify(prior), ...(role ?? []), ...(previous ? [previous] : [])]);
}

async function linkedLogin(db, login, { service, link, revision }, kind, { account, attempt }, condition = "", scope = []) {
  const owner = identity(login);
  if (!owner || ![service, link, revision, account, attempt].every(isId)) return null;
  const linked = `FROM (${live}) l
    JOIN recovery_enrollments e ON e.discordId = l.discordId
    WHERE e.service = ? AND e.link = ? AND e.revision = ?
      ${condition}
      AND NOT EXISTS (SELECT 1 FROM recovery_logins WHERE sessionId = l.id)`;
  const args = [...owner, service, link, revision, ...scope];
  // Fixed-width lowercase hex: account + attempt, then the exact admission
  // or removal control ID or sign-in parent tip. A failed object commit may leave a
  // spend in D1. Fence competing permits, including across fresh sessions.
  const prefix = account + attempt;
  const claims = `FROM recovery_logins WHERE binding GLOB ? AND kind IN ('sign_in', 'admit', 'revoke_device', 'placement')`;
  const row = await first(db, `SELECT l.deadline, (SELECT count(*) ${claims}) AS prior ${linked}`,
    prefix + "*", ...args);
  if (!Number.isSafeInteger(row?.deadline)) return null;
  return {
    deadline: row.deadline,
    async spend(view, device, expires, commitment) {
      const enrollment = view.enrollment;
      if (enrollment.service !== service || enrollment.link !== link || enrollment.revision !== revision
          || view.account !== account || !isId(commitment)
          || (kind === "placement" ? device !== null : !isId(device))
          || !Number.isSafeInteger(expires) || expires > row.deadline) return false;
      const binding = prefix + commitment;
      return !!await first(db, `INSERT INTO recovery_logins(sessionId, link, kind, binding, device)
        SELECT l.id, e.link, ?, ?, ? ${linked}
          AND l.deadline >= ? AND julianday('now') < julianday(? / 1000.0, 'unixepoch')
          AND (SELECT count(*) ${claims}) = ?
          AND NOT EXISTS (SELECT 1 ${claims} AND
            (kind != ? OR binding != ? OR link != e.link OR device IS NOT ?))
        ON CONFLICT(sessionId) DO NOTHING RETURNING 1 AS spent`,
      kind, binding, device, ...args, expires, expires, prefix + "*", row.prior, prefix + "*", kind, binding, device);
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
