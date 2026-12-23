import assert from "node:assert/strict";
import { createPrivateKey, createPublicKey, randomBytes, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import {
  AlreadyLinkedToDifferentDiscordError, applyDiscordOperation, automaticLogin, challengeRecovery, deviceLogin, enrollRecovery,
  matchesEnrollment,
} from "./recovery-enrollment.mjs";
import { signNotice } from "./recovery-proof.mjs";
import { RecoveryStore } from "./recovery-store.mjs";
import { recoveryMigrations, recoverySchema } from "./tests/migrations.mjs";
import { recoveryStorage } from "./tests/recovery-storage.mjs";

const { service, cases } = JSON.parse(readFileSync(new URL("../doc/vectors/recovery-service.json", import.meta.url)));
const [original, paired] = cases;
const raw = value => Buffer.from(value, "hex");
const id = byte => Buffer.alloc(32, byte).toString("hex");
const seed = byte => raw("302e020100300506032b657004220420" + id(byte));
const key = byte => createPrivateKey({ key: seed(byte), format: "der", type: "pkcs8" });
const signer = byte => crypto.subtle.importKey("pkcs8", seed(byte), "Ed25519", false, ["sign"]);
const privateKey = await signer(1);

function signup(nonce, { byte = 3, revision = id(32), pin = service, link = randomBytes(32).toString("hex") } = {}) {
  const root = Buffer.from(createPublicKey(key(byte)).export({ format: "jwk" }).x, "base64url").toString("hex");
  const network = id(31);
  const bytes = Buffer.concat([Buffer.from("lalia/recovery/enroll\0"),
    raw(network), raw(root), raw(revision), raw(pin), raw(nonce), raw(link)]);
  return { network, root, revision, service: pin, nonce, link, signature: sign(null, bytes, key(byte)).toString("hex") };
}

const alice = { id: "alice", discordId: "123456789012345678" };
const bob = { id: "bob", discordId: "123456789012345679" };

async function fixture(t) {
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  db.exec(recoveryMigrations.join("\n"));
  for (const { id, discordId } of [alice, bob]) {
    // Neither mailbox can be used for password recovery.
    db.prepare(`INSERT INTO user(id, name, email, emailVerified, recoveryBlocked, discordId, createdAt, updatedAt)
      VALUES (?, ?, ?, 0, 1, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)`).run(id, id, `${id}@example.org`, discordId);
    db.prepare(`INSERT INTO account(id, accountId, providerId, userId, createdAt, updatedAt)
      VALUES (?, ?, 'discord', ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)`).run(id, discordId, id);
  }
  function login(user = alice) {
    const id = crypto.randomUUID();
    db.prepare(`INSERT INTO session(id, userId, token, discordSignIn, createdAt, updatedAt, expiresAt)
      VALUES (?, ?, ?, 1, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, datetime('now', '+1 day'))`)
      .run(id, user.id, crypto.randomUUID());
    return { user, session: { id, userId: user.id, discordSignIn: true, createdAt: new Date() } };
  }
  const storage = recoveryStorage(t);
  const challenge = who => challengeRecovery(db, service, privateKey, who);
  const enroll = (who, body) => enrollRecovery(db, service, privateKey, who, body);
  const register = async (who, options) => enroll(who, signup((await challenge(who)).nonce, options));
  function apply(who, enrollment, body = begin(), certified = body.request) {
    // Recreate the coordinator store on every call.
    const store = new RecoveryStore(storage, (row, pending) => signNotice(row, privateKey, pending), () => true);
    return applyDiscordOperation(store, service, body, {
      db, login: who, enrollment, certified,
      now: original.pending.row[body.kind === "finalize" ? "eligible" : "started"],
    });
  }
  return { db, login, challenge, enroll, register, apply, storage };
}

function begin(vector = original) {
  return { kind: "begin", request: vector.request, signatures: vector.begin };
}

test("automatic admission spends one fresh, exact Discord role with its linked identity", async t => {
  const { db, login, register } = await fixture(t);
  const env = { DISCORD_GUILD_ID: "111", DISCORD_ROLE_ID: "222" };
  const enrollment = await register(login());
  const view = { enrollment, account: id(13), attempt: id(14), prior_links: [id(56)] };
  const set = (who, role) => db.prepare("UPDATE session SET discordRole = ? WHERE id = ?").run(role, who.session.id);
  const allow = who => set(who, `${who.user.discordId}:111:222`);
  const issue = who => automaticLogin(db, who, view, env);
  const other = login(bob);
  allow(other);
  assert.equal(await issue(other), null);
  const owner = login();
  owner.session.discordRole = `${alice.discordId}:111:222`;
  assert.equal(await issue(owner), null);
  assert.ok(await deviceLogin(db, owner, enrollment, view));
  for (const role of [`${bob.discordId}:111:222`, `${alice.discordId}:222:111`, `${alice.discordId}:111:2222`]) {
    set(owner, role);
    assert.equal(await issue(owner), null);
  }
  allow(owner);
  assert.equal(await automaticLogin(db, owner, { ...view, prior_links: [enrollment.link] }, env), null);
  assert.equal(await automaticLogin(db, owner, { ...view, prior_links: [] }, env), null);
  const permit = await issue(owner);
  const spend = p => p.spend(view, id(15), p.deadline, id(16));
  set(owner, null);
  assert.equal(await spend(permit), false);
  allow(owner);
  db.prepare("UPDATE session SET createdAt = datetime('now', '-10 minutes') WHERE id = ?").run(owner.session.id);
  assert.equal(await spend(permit), false);
  assert.equal(await issue(owner), null);
  const one = login(), two = login();
  allow(one);
  allow(two);
  const permits = await Promise.all([issue(one), issue(two)]);
  assert.deepEqual((await Promise.all(permits.map(spend))).sort(), [false, true]);
  const [spent] = db.prepare("SELECT sessionId FROM recovery_logins WHERE kind = 'admit'").all();
  const used = spent.sessionId === one.session.id ? one : two;
  assert.equal(await issue(used), null);
  assert.equal(await deviceLogin(db, used, enrollment, view), null);
  const retry = await issue(used === one ? two : one);
  assert.equal(await retry.spend(view, id(15), retry.deadline, id(17)), false);
  assert.equal(await retry.spend(view, id(18), retry.deadline, id(16)), false);
  assert.equal(await spend(retry), true);
});

test("exact root proof and independently pinned signer are required before storage", async t => {
  const { login } = await fixture(t);
  const who = login();
  const body = signup(id(171), { link: id(188) });
  const { signature, nonce, link } = body;
  for (const field of Object.keys(body)) {
    const missing = { ...body };
    delete missing[field];
    assert.equal(await enrollRecovery(null, service, privateKey, who, missing), null);
  }
  for (const value of [
    null, [], { ...body, discordId: alice.discordId }, { ...body, link: id(9) }, { ...body, nonce: id(7) },
    { ...body, nonce: nonce.toUpperCase() }, { ...body, link: link.toUpperCase() },
    { ...body, nonce: nonce.slice(2) }, { ...body, link: link + "00" },
    { ...body, signature: signature.toUpperCase() }, { ...body, signature: signature.slice(2) },
    { ...body, network: body.network.toUpperCase() }, { ...body, network: id(4) },
    { ...body, root: id(0) }, { ...body, revision: id(9) }, signup(nonce, { byte: 1 }),
    signup(nonce, { pin: signup(nonce, { byte: 5 }).root }), signup(nonce, { link: nonce }),
  ]) assert.equal(await enrollRecovery(null, service, privateKey, who, value), null);
  await assert.rejects(challengeRecovery(null, service, await signer(2), who), /Wrong recovery service key/);
  await assert.rejects(enrollRecovery(null, service, await signer(2), who, body), /Wrong recovery service key/);
});

test("one signed challenge per live unused login survives restart and is pinned to its service", async t => {
  const { db, login, challenge, enroll } = await fixture(t);
  const who = login();
  const [a, b] = await Promise.all([challenge(who), challenge(who)]);
  const { nonce } = a;
  assert.match(nonce, /^[0-9a-f]{64}$/);
  const bytes = Buffer.concat([Buffer.from("lalia/recovery/challenge\0"), raw(service), raw(nonce)]);
  assert.deepEqual(a, { service, nonce, signature: sign(null, bytes, key(1)).toString("hex") });
  assert.deepEqual(b, a);
  db.exec(recoverySchema);
  assert.deepEqual(await challenge(who), a);
  assert.notEqual((await challenge(login())).nonce, nonce);
  const pin = signup(nonce, { byte: 5 }).root;
  const changed = await signer(5);
  assert.equal(await challengeRecovery(db, pin, changed, who), null);
  assert.equal(await enrollRecovery(db, pin, changed, who, signup(nonce, { pin })), null);
  assert.equal(await enroll(who, signup(id(99))), null);
  assert.ok(await enroll(who, signup(nonce)));
  assert.equal(await challenge(who), null);
});

test("signup returns only the signed receipt, immutable across authenticated retries", async t => {
  const { db, login, challenge, enroll } = await fixture(t);
  const who = login();
  const body = signup((await challenge(who)).nonce);
  const [a, b] = await Promise.all([enroll(who, body), enroll(who, body)]);
  const { network, root, revision, nonce, link } = body;
  const bytes = Buffer.concat([Buffer.from("lalia/recovery/enrolled\0"),
    raw(network), raw(root), raw(revision), raw(service), raw(link)]);
  assert.deepEqual(a, { network, root, revision, service, link, signature: sign(null, bytes, key(1)).toString("hex") });
  assert.deepEqual(b, a);
  db.exec(recoverySchema);
  assert.equal(await enroll(login(bob), body), null);
  assert.equal(await enroll(who, signup(nonce, { byte: 6 })), null);
  assert.equal(await enroll(who, signup(nonce)), null);
  const other = login();
  const otherNonce = (await challenge(other)).nonce;
  assert.equal(await enroll(other, signup(nonce, { byte: 6 })), null);
  assert.equal(await enroll(other, signup(nonce, { link, revision: id(33) })), null);
  assert.equal(await enroll(other, signup(otherNonce, { link, revision: id(33) })), null);
  assert.equal(await enroll(other, signup(otherNonce)), null);
  assert.equal(await enroll(other, { ...body, signature: "00".repeat(64) }), null);
  db.prepare("DELETE FROM session WHERE id = ?").run(who.session.id);
  assert.equal(await enroll(who, body), null);
  assert.deepEqual(await enroll(other, body), a);
  assert.equal(await enroll(other, signup(otherNonce, { byte: 6 })), null);
  assert.equal(await challenge(other), null);
});

test("a renewed draft racing a lost receipt must match the original signup and the new login", async t => {
  const { login, challenge, enroll } = await fixture(t);
  const first = login(), next = login(), other = login();
  const original = signup((await challenge(first)).nonce);
  const renewed = signup((await challenge(next)).nonce, { link: original.link });
  const receipt = await enroll(first, original);
  assert.ok(receipt);
  assert.equal(await enroll(other, renewed), null);
  assert.deepEqual(await enroll(next, renewed), receipt);
  assert.deepEqual(await enroll(next, renewed), receipt);
  assert.equal(await challenge(next), null);
  assert.deepEqual(await enroll(other, original), receipt);
});

test("a copied signup cannot win under a different Discord identity or another session", async t => {
  const { login, challenge, enroll } = await fixture(t);
  const intended = login(), wrong = login(bob), other = login();
  const body = signup((await challenge(intended)).nonce);
  await challenge(wrong);
  await challenge(other);
  assert.deepEqual(await Promise.all([enroll(wrong, body), enroll(other, body)]), [null, null]);
  const [replay, receipt] = await Promise.all([enroll(wrong, body), enroll(intended, body)]);
  assert.equal(replay, null);
  assert.equal(receipt.link, body.link);
  assert.deepEqual(await enroll(other, body), receipt);
});

test("only a fresh root proof for Bob's own login reveals a different Discord link", async t => {
  const { login, challenge, enroll, register } = await fixture(t);
  const initial = login();
  const original = signup((await challenge(initial)).nonce);
  const receipt = await enroll(initial, original);
  const other = await register(login(), { byte: 6 });
  const who = login(bob);
  const { nonce } = await challenge(who);
  const body = signup(nonce);
  assert.equal(await enroll(who, original), null);
  assert.equal(await enroll(who, signup(original.nonce)), null);
  assert.equal(await enroll(who, signup((await challenge(login(bob))).nonce)), null);
  assert.equal(await enroll(who, { ...body, signature: original.signature }), null);
  assert.equal(await enroll(who, signup(nonce, { link: receipt.link })), null);
  assert.equal(await enroll(who, signup(nonce, { link: other.link })), null);
  await assert.rejects(enroll(who, body), AlreadyLinkedToDifferentDiscordError);
  assert.deepEqual(await enroll(initial, original), receipt);
  assert.ok(await enroll(who, signup(nonce, { byte: 7 })));
  assert.equal(await enroll(who, body), null);
});

test("a stale or invalid challenge or login hides a different Discord link", async t => {
  for (const change of [
    "UPDATE recovery_challenges SET issuedAt = julianday('now', '-10 minutes')",
    "UPDATE recovery_challenges SET signature = lower(hex(zeroblob(64)))",
    "UPDATE recovery_challenges SET discordId = '111'",
    "UPDATE session SET expiresAt = CURRENT_TIMESTAMP",
    "DELETE FROM account WHERE userId = 'bob'",
  ]) {
    const { db, login, challenge, enroll, register } = await fixture(t);
    assert.ok(await register(login()));
    const who = login(bob);
    const body = signup((await challenge(who)).nonce);
    db.exec(change);
    assert.equal(await enroll(who, body), null, change);
  }
});

test("one nonce cannot enroll competing roots and link collisions are ordinary rejections", async t => {
  const { login, challenge, enroll } = await fixture(t);
  const who = login();
  const { nonce } = await challenge(who);
  const results = await Promise.all([enroll(who, signup(nonce)), enroll(who, signup(nonce, { byte: 6 }))]);
  assert.equal(results.filter(Boolean).length, 1);
  const { link } = results.find(Boolean);
  const other = login(bob);
  const next = (await challenge(other)).nonce;
  assert.equal(await enroll(other, signup(next, { byte: 7, link })), null);
  assert.ok(await enroll(other, signup(next, { byte: 7 })));
});

test("a failed login claim rolls back signup and leaves its challenge usable", async t => {
  const { db, login, challenge, enroll } = await fixture(t);
  const who = login();
  const issued = await challenge(who);
  const body = signup(issued.nonce);
  db.exec(`CREATE TRIGGER fail_login BEFORE INSERT ON recovery_logins
    BEGIN SELECT RAISE(ABORT, 'claim failed'); END`);
  await assert.rejects(enroll(who, body), /claim failed/);
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_enrollments").get().n, 0);
  db.exec("DROP TRIGGER fail_login");
  assert.deepEqual(await challenge(who), issued);
  assert.ok(await enroll(who, body));
});

test("an expired challenge cannot be refreshed or redeemed, even with a fresh session", async t => {
  const { db, login, challenge, enroll } = await fixture(t);
  const who = login();
  const body = signup((await challenge(who)).nonce);
  db.exec("UPDATE recovery_challenges SET issuedAt = julianday('now', '-10 minutes')");
  assert.equal(await challenge(who), null);
  assert.equal(await enroll(who, body), null);
  assert.equal(await enroll(login(), body), null);
  const next = login();
  const renewed = signup((await challenge(next)).nonce, { link: body.link });
  const receipt = await enroll(next, renewed);
  assert.equal(receipt.link, body.link);
  assert.deepEqual(await enroll(login(), renewed), receipt);
});

test("all gates recheck the actual live Discord association and age after authentication", async t => {
  for (const change of [
    "UPDATE session SET discordSignIn = 0",
    "UPDATE session SET createdAt = datetime('now', '-10 minutes')",
    "UPDATE session SET createdAt = datetime('now', '+1 minute')",
    "UPDATE session SET expiresAt = CURRENT_TIMESTAMP",
    "UPDATE session SET userId = 'bob'",
    "DELETE FROM session",
    "UPDATE user SET suspended = 1",
    "UPDATE account SET providerId = 'google'",
    "UPDATE account SET accountId = '111' WHERE userId = 'alice'",
    "UPDATE account SET userId = 'bob'",
  ]) {
    const { db, login, challenge, enroll, apply } = await fixture(t);
    const initial = login();
    const original = signup((await challenge(initial)).nonce);
    const receipt = await enroll(initial, original);
    const who = login();
    const body = signup((await challenge(who)).nonce, { byte: 6 });
    const signupAttempt = enroll(who, body);
    const operation = apply(who, receipt);
    const issuance = challenge(login());
    db.exec(change);
    assert.equal(await issuance, null, change);
    assert.equal(await challenge(who), null, change);
    assert.equal(await signupAttempt, null, change);
    assert.equal(await operation, null, change);
    assert.equal(await enroll(who, original), null, change);
  }
});

test("a second enrolled Discord user with the same revision must match the exact link", async t => {
  const { db, login, register, apply } = await fixture(t);
  const aliceReceipt = await register(login());
  const bobReceipt = await register(login(bob), { byte: 6 });
  assert.equal(aliceReceipt.revision, bobReceipt.revision);
  assert.notEqual(aliceReceipt.link, bobReceipt.link);
  const who = login(bob);
  assert.equal(await matchesEnrollment(db, who, aliceReceipt), false);
  assert.equal(await matchesEnrollment(db, who, bobReceipt), true);
  assert.equal(await apply(who, aliceReceipt), null);
  assert.ok(await apply(who, bobReceipt));
});

test("only a verified approval spends a matching login; a retry and finalization need new ones", async t => {
  const { login, challenge, enroll, apply } = await fixture(t);
  const initial = login();
  const body = signup((await challenge(initial)).nonce);
  const receipt = await enroll(initial, body);
  assert.equal(await apply(initial, receipt), null);
  const retry = login();
  assert.deepEqual(await enroll(retry, body), receipt);
  assert.equal(await apply(retry, receipt), null);
  assert.equal(await apply(login(bob), receipt), null);
  const who = login();
  const unused = signup((await challenge(who)).nonce, { byte: 6 });
  for (const field of ["link", "revision", "service"]) {
    assert.equal(await apply(who, { ...receipt, [field]: id(8) }), null);
  }
  assert.equal(await apply(who, receipt, { ...begin(), signatures: original.finalize }), null);
  assert.equal(await apply(who, receipt, { ...begin(), binding: original.binding }), null);
  const pending = await apply(who, receipt);
  assert.equal(pending.signature, original.pending.signature);
  assert.equal(await challenge(who), null);
  assert.equal(await enroll(who, unused), null);
  assert.equal(await apply(who, receipt), null);
  assert.deepEqual(await apply(login(), receipt), pending);
  const finalize = { ...begin(), kind: "finalize", signatures: original.finalize };
  assert.equal(await apply(who, receipt, finalize), null);
  assert.equal((await apply(login(), receipt, finalize)).signature, original.finalized.signature);
});

test("device cancellation authenticates the actual actor and consumes a separate login", async t => {
  const { login, register, apply } = await fixture(t);
  const receipt = await register(login());
  const who = login();
  await apply(who, receipt);
  const { request, cancel } = original;
  const { device, signer, signature } = cancel.other;
  const actor = { ...request, device, signer };
  const body = { kind: "cancel", request, by: "signed_in_device", device, signature };
  assert.equal(await apply(who, receipt, body, actor), null);
  assert.equal(await apply(login(bob), receipt, body, actor), null);
  const fresh = login();
  assert.equal(await apply(fresh, receipt, { kind: "cancel", request, by: "old_code", signature: cancel.old_code }), null);
  assert.equal(await apply(fresh, receipt, body), null);
  assert.equal((await apply(fresh, receipt, body, actor)).row.phase, "cancelled");
  assert.equal(await apply(fresh, receipt, body, actor), null);
});

test("login claims serialize across links and a verified digest cannot migrate to another link", async t => {
  const { db, login, challenge, register, apply } = await fixture(t);
  const first = await register(login());
  const second = await register(login(), { byte: 6 });
  const who = login();
  const results = await Promise.all([apply(who, first), apply(who, second)]);
  assert.equal(results.filter(Boolean).length, 1);
  const [winner, loser] = results[0] ? [first, second] : [second, first];
  db.exec(recoverySchema);
  assert.equal(await apply(who, loser, begin(paired)), null);
  assert.equal(await challenge(who), null);
  assert.equal(await apply(login(), loser), null);
  assert.equal((await apply(login(), winner)).signature, original.pending.signature);
});

test("a failed store commit cannot restore a login, even for a different signed operation", async t => {
  const { login, register, apply, storage } = await fixture(t);
  const receipt = await register(login());
  const who = login();
  storage.failCommit = true;
  await assert.rejects(apply(who, receipt), /commit failed/);
  storage.failCommit = false;
  assert.equal(await apply(who, receipt, begin(paired)), null);
  assert.equal((await apply(login(), receipt, begin(paired))).signature, paired.pending.signature);
});
