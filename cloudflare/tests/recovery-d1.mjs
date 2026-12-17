// Run explicitly with node --test tests/recovery-d1.mjs from cloudflare/.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { Miniflare, convertV4MiniflareOptions } from "miniflare";
import {
  AlreadyLinkedToDifferentDiscordError, applyDiscordOperation, authorizeNative, challengeRecovery, deviceLogin,
  enrollRecovery, indexDirectory, locateNative, matchesEnrollment, redeemNative,
} from "../recovery-enrollment.mjs";
import { signNotice } from "../recovery-proof.mjs";
import { RecoveryStore } from "../recovery-store.mjs";
import { recoveryStorage } from "./recovery-storage.mjs";
import { migrate } from "./runtime.mjs";

const { service, cases } = JSON.parse(readFileSync(new URL("../../doc/vectors/recovery-service.json", import.meta.url)));
const id = byte => Buffer.alloc(32, byte).toString("hex");
const signer = byte => crypto.subtle.importKey("pkcs8",
  Buffer.from("302e020100300506032b657004220420" + id(byte), "hex"), "Ed25519", false, ["sign"]);
const privateKey = await signer(1);
const rootKey = await signer(3);

async function signup({ nonce }) {
  const network = id(31), root = cases[0].request.root, revision = id(32);
  const link = crypto.getRandomValues(new Uint8Array(32)).toHex();
  const bytes = Buffer.concat([Buffer.from("lalia/recovery/enroll\0"),
    Buffer.from(network + root + revision + service + nonce + link, "hex")]);
  const signature = new Uint8Array(await crypto.subtle.sign("Ed25519", rootKey, bytes)).toHex();
  return { network, root, revision, service, nonce, link, signature };
}

async function fixture(t) {
  const mf = new Miniflare(convertV4MiniflareOptions({
    compatibilityDate: "2026-09-01", cf: false, modules: true, script: "export default {};",
    d1Databases: ["AUTH_DB"],
    outboundService() { throw new Error("Unexpected outbound request"); },
  }));
  t.after(() => mf.dispose());
  const db = await migrate(mf, { recovery: true });
  const alice = { id: "alice", discordId: "123456789012345678" };
  const bob = { id: "bob", discordId: "123456789012345679" };
  for (const { id, discordId } of [alice, bob]) {
    await db.batch([
      db.prepare(`INSERT INTO user(id, name, email, emailVerified, recoveryBlocked, discordId, createdAt, updatedAt)
        VALUES (?, ?, ?, 0, 1, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)`).bind(id, id, `${id}@example.org`, discordId),
      db.prepare(`INSERT INTO account(id, accountId, providerId, userId, createdAt, updatedAt)
        VALUES (?, ?, 'discord', ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)`).bind(id, discordId, id),
    ]);
  }
  async function login(user = alice) {
    const id = crypto.randomUUID();
    await db.prepare(`INSERT INTO session(id, userId, token, discordSignIn, createdAt, updatedAt, expiresAt)
      VALUES (?, ?, ?, 1, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, datetime('now', '+1 day'))`)
      .bind(id, user.id, crypto.randomUUID()).run();
    return { user, session: { id, userId: user.id } };
  }
  const challenge = who => challengeRecovery(db, service, privateKey, who);
  const enroll = (who, body) => enrollRecovery(db, service, privateKey, who, body);
  return { db, login, bob, challenge, enroll };
}

test("D1 serializes challenge and receipt retries for the same Discord identity", async t => {
  const { db, login, bob, challenge, enroll } = await fixture(t);
  const owner = await login(), other = await login(bob);
  const [a, b] = await Promise.all([challenge(owner), challenge(owner)]);
  assert.equal(a.service, service);
  assert.deepEqual(b, a);
  const body = await signup(a);
  const otherChallenge = await challenge(other);
  assert.equal(await enroll(other, body), null);
  const [receipt, retry] = await Promise.all([enroll(owner, body), enroll(owner, body)]);
  assert.equal(receipt.link, body.link);
  assert.deepEqual(retry, receipt);
  assert.equal(await challenge(owner), null);
  assert.equal(await enroll(other, body), null);
  await assert.rejects(enroll(other, await signup(otherChallenge)), AlreadyLinkedToDifferentDiscordError);
  assert.equal(await matchesEnrollment(db, other, receipt), false);
  assert.deepEqual(await challenge(other), otherChallenge);
  const fresh = await login();
  assert.equal(await matchesEnrollment(db, fresh, receipt), true);
  assert.deepEqual(await enroll(fresh, body), receipt);
  assert.equal(await challenge(fresh), null);
});

test("D1 serializes device grants by both login and account attempt", async t => {
  const { db, login, bob, challenge, enroll } = await fixture(t);
  const owner = await login();
  const enrollment = await enroll(owner, await signup(await challenge(owner)));
  const view = { enrollment, account: id(35) };
  assert.equal(await deviceLogin(db, owner, enrollment), null);
  assert.equal(await deviceLogin(db, await login(bob), enrollment), null);
  const [one, two] = await Promise.all([login(), login()]);
  const permits = await Promise.all([one, two].map(who => deviceLogin(db, who, enrollment)));
  const spend = (permit, n) => permit.spend(view, id(n), id(10 + n), permit.deadline);
  const wins = await Promise.all(permits.map(permit => spend(permit, 1)));
  assert.deepEqual(wins.toSorted(), [false, true]);
  assert.equal(await spend(permits[wins.indexOf(true)], 2), false);
  const other = permits[wins.indexOf(false)];
  await db.prepare("UPDATE session SET expiresAt = datetime('now','+1 minute')").run();
  assert.equal(await spend(other, 2), false);
});

test("D1 spends the native code once, bound to S256, redirect, session and service", async t => {
  const { db, login } = await fixture(t);
  // RFC 7636 Appendix B.
  const code_verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
  const code_challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
  const redirect_uri = "http://127.0.0.1:55432/lalia";
  const params = { code_challenge, code_challenge_method: "S256", redirect_uri };
  const owner = await login();
  for (const change of [{ code_challenge_method: "plain" }, { redirect_uri: "http://localhost:55432/lalia" },
    { redirect_uri: redirect_uri + "?extra" }, { redirect_uri: "http://127.0.0.1:65536/lalia" }]) {
    assert.equal(await authorizeNative(db, service, owner, { ...params, ...change }), null);
  }
  const { code } = await authorizeNative(db, service, owner, params);
  const body = { code, code_verifier, redirect_uri };
  assert.equal(await redeemNative(db, id(55), body), null);
  assert.equal(await redeemNative(db, service, { ...body, code_verifier: "a".repeat(43) }), null);
  assert.equal(await redeemNative(db, service, { ...body, redirect_uri: "http://127.0.0.1:55431/lalia" }), null);
  const results = await Promise.all([redeemNative(db, service, body), redeemNative(db, service, body)]);
  assert.deepEqual(results.filter(Boolean), [owner]);
  assert.equal(await authorizeNative(db, service, owner, params), null);
  for (const change of ["UPDATE native_login SET issued=julianday('now','-1 minute')", "DELETE FROM session"]) {
    const next = await authorizeNative(db, service, await login(), params);
    await db.prepare(change).run();
    assert.equal(await redeemNative(db, service, { ...body, ...next }), null);
  }
});

test("a fresh PKCE login locates just one confirmed directory without spending the receipt", async t => {
  const { db, login, bob, challenge, enroll } = await fixture(t);
  const signupLogin = await login();
  const enrollment = await enroll(signupLogin, await signup(await challenge(signupLogin)));
  const scope = { network: id(51), account: id(52) };
  const params = {
    redirect_uri: "http://127.0.0.1:55432/lalia", code_challenge_method: "S256",
    code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
  };
  const code = async owner => ({
    ...await authorizeNative(db, service, owner, params), redirect_uri: params.redirect_uri,
    code_verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
  });
  const locate = body => locateNative(db, service, body);
  assert.equal(await locate(await code(await login())), null);
  await indexDirectory(db, { ...scope, enrollment });
  await indexDirectory(db, { ...scope, enrollment });
  assert.equal(await locate(await code(await login(bob))), null);
  const owner = await login();
  const proof = await code(owner);
  assert.equal(await locate({ ...proof, code_verifier: "b".repeat(48) }), null);
  const results = await Promise.all([locate(proof), locate(proof)]);
  assert.deepEqual(results.filter(Boolean), [{ login: owner, ...scope }]);
  assert.deepEqual(await redeemNative(db, service, proof), owner);
  const spent = await code(await login());
  assert.ok(await redeemNative(db, service, spent));
  assert.equal(await locate(spent), null);
  const expired = await code(await login());
  await db.prepare("UPDATE native_login SET issued=julianday('now','-1 minute')").run();
  assert.equal(await locate(expired), null);
  await indexDirectory(db, { ...scope, enrollment, network: id(53) });
  assert.deepEqual(await locate(await code(await login())), { multiple: true });
  const suspended = await code(await login());
  await db.prepare("UPDATE user SET suspended=1").run();
  assert.equal(await locate(suspended), null);
});

test("D1 spends one Discord login on exactly one of two competing begin operations", async t => {
  const { db, login, bob, challenge, enroll } = await fixture(t);
  const owner = await login();
  const enrollment = await enroll(owner, await signup(await challenge(owner)));
  // Independent stores prevent the pending-notice policy from masking a double spend in D1.
  const operations = cases.map(({ request, begin, pending }) => {
    const store = new RecoveryStore(recoveryStorage(t), row => signNotice(row, privateKey), () => true);
    return login => applyDiscordOperation(store, service, { kind: "begin", request, signatures: begin }, {
      db, login, enrollment, certified: request, now: pending.row.started,
    });
  });
  assert.equal(await operations[0](owner), null);
  assert.equal(await operations[0](await login(bob)), null);
  const fresh = await login();
  const results = await Promise.all(operations.map(begin => begin(fresh)));
  const winner = results.findIndex(Boolean);
  assert.notEqual(winner, -1);
  assert.equal(results[winner].signature, cases[winner].pending.signature);
  const loser = 1 - winner;
  assert.equal(results[loser], null);
  assert.equal(await operations[winner](fresh), null);
  assert.equal(await challenge(fresh), null);
  assert.equal((await operations[loser](await login())).signature, cases[loser].pending.signature);
});
