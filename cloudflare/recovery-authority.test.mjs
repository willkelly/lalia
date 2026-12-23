import assert from "node:assert/strict";
import { hash } from "node:crypto";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { RecoveryAuthority } from "./recovery-authority.mjs";
import { RecoveryStore } from "./recovery-store.mjs";
import { MoreRecoveryChecks } from "./recovery-wasm.mjs";
import { recoveryMigrations } from "./tests/migrations.mjs";
import { recoveryStorage } from "./tests/recovery-storage.mjs";
import { relayAccess } from "./worker.mjs";

const { service, cases } = JSON.parse(readFileSync(new URL("../doc/vectors/recovery-service.json", import.meta.url)));
const { request, pending, begin: signatures, cancel } = cases[0];
const id = byte => Buffer.alloc(32, byte).toString("hex");
const privateKey = await crypto.subtle.importKey("pkcs8",
  Buffer.from("302e020100300506032b657004220420" + id(1), "hex"), "Ed25519", false, ["sign"]);
const { network, account, authority, device, signer, root, tip } = request;
const scope = { network, account, authority };
const begin = { kind: "begin", request, signatures };
const stop = { kind: "cancel", request, by: "old_code", signature: cancel.old_code };
const recover = { kind: "recover", ...scope };
const now = pending.row.started;
const login = { user: { id: "owner", discordId: "123456789012345678" }, session: { id: "fresh", userId: "owner" } };

// Synthetic verifier outputs, independent of the operation and directory JSON.
const enrollment = { service, link: id(31), revision: id(32) };
const initial = {
  network, account, enrollment, current_tip: tip, frontier: [id(41)],
  uploaders: { authority, devices: { [device]: signer } },
  certified: { ...scope, device, signer, root, tip },
};
const advanced = { ...initial, current_tip: id(42), frontier: [id(43), id(44)], certified: scope };
const revoked = { ...initial, current_tip: id(45), frontier: [id(46)], certified: null };

async function fixture(t) {
  const storage = recoveryStorage(t);
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  db.exec(recoveryMigrations.join("\n"));
  db.prepare(`INSERT INTO user(id,name,email,emailVerified,recoveryBlocked,discordId,createdAt,updatedAt)
    VALUES ('owner','Owner','owner@example.org',0,1,?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(login.user.discordId);
  db.prepare(`INSERT INTO account(id,accountId,providerId,userId,createdAt,updatedAt)
    VALUES ('discord',?,'discord','owner',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(login.user.discordId);
  db.exec(`INSERT INTO session(id,userId,token,discordSignIn,createdAt,updatedAt,expiresAt)
    VALUES ('fresh','owner','token',1,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,datetime('now','+1 day'))`);
  db.prepare(`INSERT INTO recovery_challenges(sessionId,discordId,service,nonce,signature)
    VALUES ('signup',?,?,?,'unused')`).run(login.user.discordId, service, id(33));
  db.prepare(`INSERT INTO recovery_enrollments(network,root,revision,service,proof,nonce,link,signature,discordId,sessionId)
    VALUES (?,?,?,?,'unused',?,?,'unused',?,'signup')`)
    .run(id(34), root, enrollment.revision, service, id(33), enrollment.link, login.user.discordId);

  const archive = new RecoveryStore(storage, assert.fail, assert.fail);
  const open = (certify, backend = storage) =>
    new RecoveryAuthority({ storage: backend, db, service, privateKey, certify });
  async function start() {
    const notice = await open(() => initial).apply(begin, {}, { now, login });
    assert.deepEqual({ row: notice.row, signature: notice.signature }, pending);
    archive.acknowledge(notice.id);
    return notice;
  }
  return { storage, archive, open, start, db };
}

test("a linked relay route fences legacy approval across failed commits, restart and a cut", async t => {
  const { storage, db, open } = await fixture(t);
  const endpoint = id(61), retired = id(62), token = id(63);
  const origin = "https://auth.example.org";
  const env = { PUBLIC_ORIGIN: origin, RELAY_TOKEN_SHA256: hash("sha256", token),
    AUTH_DB: db, RECOVERY_SERVICE: service };
  let legacy = 0;
  const ctx = { exports: {
    Registration: { getByName: () => ({ fetch() { legacy++; return Response.json(true); } }) },
    Recovery: { getByName(name) {
      assert.equal(name, `${origin}:${network}:${account}`);
      return { async fetch(request) {
        assert.equal(request.headers.has("Authorization"), false);
        const allowed = open(assert.fail).relayAllowed(await request.json());
        return Response.json(allowed, { status: allowed ? 200 : 403 });
      } };
    } },
  } };
  async function check(key, allowed) {
    const reply = await relayAccess(new Request(`${origin}/relay-auth`, {
      method: "POST", headers: { Authorization: `Bearer ${token}`, "X-Iroh-Endpoint-Id": key },
    }), env, ctx);
    assert.equal(reply.status, allowed ? 200 : 403);
    assert.equal(reply.headers.get("X-Lalia-Endpoint"), key);
    assert.equal(await reply.json(), allowed);
  }
  await check(endpoint, true);
  assert.equal(legacy, 1);
  const proof = { pin: {}, directory: { changes: [] } };
  const server = open(({ operation }) => operation.kind === "bootstrap" ? { bootstrap: scope, enrollment }
    : { ...initial, relay: { [endpoint]: true, [retired]: false } });
  const upload = () => server.advanceStep(scope, proof, { login });
  db.exec(`CREATE TRIGGER block_route BEFORE INSERT ON relay_directory
    BEGIN SELECT RAISE(ABORT, 'routing unavailable'); END`);
  await assert.rejects(upload(), /routing unavailable/);
  assert.equal(storage.sql.exec("SELECT tip FROM recovery_views").toArray().length, 0);
  db.exec("DROP TRIGGER block_route");
  assert.equal(await upload(), true);
  await check(endpoint, true);
  await check(retired, false);
  db.exec("UPDATE user SET suspended=1");
  await check(endpoint, false);
  db.exec("UPDATE user SET suspended=0");
  await check(endpoint, true);
  const added = id(64);
  const change = () => open(() => ({ ...advanced, relay: { [endpoint]: false, [added]: true } }))
    .advance(scope, proof);
  storage.failCommit = true;
  await assert.rejects(change(), /commit failed/);
  storage.failCommit = false;
  await check(added, false);
  await check(endpoint, true);
  assert.equal(await change(), true);
  await check(endpoint, false);
  await check(added, true);
  storage.sql.exec("DELETE FROM recovery_confirmed");
  await check(added, false);
  assert.equal(legacy, 1);
});

test("a displaced removal hint cannot deny another revision or outlive the verified cut", async t => {
  const { db, open, start } = await fixture(t);
  await start();
  const target = id(73), link = enrollment.link;
  const query = { network, account, target, link };
  const removed = () => open(assert.fail).relayRemoved(query);
  const hint = () => db.prepare(`SELECT observer FROM relay_removals WHERE genesis=? AND account=?`)
    .get(network, target)?.observer;
  const proof = { pin: {}, directory: { changes: [] } };
  const relay_cuts = { [target]: { link, endpoints: [] } };
  assert.ok(await open(() => ({ ...advanced, relay_cuts })).advance(scope, proof));
  assert.equal(hint(), account);
  assert.equal(removed(), true);
  for (const key of ["network", "account", "target", "link"]) {
    assert.equal(open(assert.fail).relayRemoved({ ...query, [key]: id(74) }), false);
  }
  assert.ok(await open(() => ({ ...revoked, relay_cuts: {} })).advance(scope, proof));
  assert.equal(hint(), account);
  assert.equal(removed(), false);
});

for (const sameTip of [false, true]) {
  test(`a late verification ${sameTip ? "can share the winning tip" : "cannot replace a newer frontier"}`, async t => {
    const { open, start, archive } = await fixture(t);
    const first = await start();
    const winner = sameTip ? { ...advanced, certified: null } : revoked;
    const slow = Promise.withResolvers();
    const entered = Promise.withResolvers();
    const server = open(({ saved, operation }) => {
      assert.deepEqual(saved, initial.frontier);
      if (operation.kind === "begin") return winner;
      entered.resolve();
      return slow.promise;
    });
    const late = server.apply(stop, {}, { now });
    await entered.promise;
    assert.equal(await server.apply(begin, {}, { now, login }), null);
    slow.resolve(advanced);
    const result = await late;
    if (sameTip) {
      assert.equal(result.row.phase, "cancelled");
      assert.deepEqual(archive.nextNotification(), result);
    } else {
      assert.equal(result, null);
      assert.deepEqual(archive.latest(scope), first);
      assert.equal(archive.nextNotification(), null);
    }
    // Even a rejected actor's verified frontier survives reopening.
    const reopened = open(({ saved }) => {
      assert.deepEqual(saved, winner.frontier);
      return null;
    });
    assert.equal(await reopened.apply(stop, {}, { now }), null);
  });
}

test("directory watchers see only public changes and must prove current membership again", async t => {
  const { open } = await fixture(t);
  const key = await crypto.subtle.importKey("pkcs8",
    Buffer.from("302e020100300506032b657004220420" + id(6), "hex"), "Ed25519", false, ["sign"]);
  const endpoint = id(80);
  const proof = { pin: {}, directory: { changes: [] } };
  const server = open(({ operation, proof }) => {
    if (operation.kind === "bootstrap") return { bootstrap: scope, enrollment };
    if (proof.directory.changes.length) return revoked;
    if (operation.kind !== "directory_read") return initial;
    return { ...initial, certified: operation.endpoint === endpoint ? { signer } : null };
  });
  const query = async current => {
    const challenge = await server.statusChallenge(now);
    const message = Buffer.concat([
      Buffer.from("lalia/recovery/directory-read\0"),
      Buffer.from(challenge.signature + network + account + endpoint + current, "hex"),
    ]);
    const signature = Buffer.from(await crypto.subtle.sign("Ed25519", key, message)).toString("hex");
    return { network, account, endpoint, tip: current, challenge, signature };
  };
  const read = await query(id(10));
  assert.equal(await server.watchDirectory(read, now), null);
  assert.equal(await server.advanceStep(scope, proof, { login }), true);
  for (const change of [{ endpoint: id(0) }, { tip }, { device }, { signature: pending.signature }]) {
    assert.equal(await server.watchDirectory({ ...read, ...change }, now), null);
  }
  assert.equal(await server.watchStatus(read, now), null);
  const first = await server.watchDirectory(read, now);
  assert.ok(first);
  const lines = new Response(first).text();
  assert.equal(await server.watchDirectory(read, now), null);
  const event = await server.apply(begin, proof, { now, login });
  assert.equal(event.row.phase, "pending");
  const second = await server.watchDirectory(await query(tip), now);
  assert.ok(second);
  // Replacement would already have closed the first stream and sent a
  // refresh if a private notice could wake the public subscription.
  assert.deepEqual(JSON.parse(await lines), proof.directory);
  const changes = new Response(second).text();
  assert.equal(await server.advance(scope, { pin: {}, directory: { changes: [1] } }), true);
  assert.equal(await changes, 'null\n{"refresh":true}\n');
  assert.equal(await server.watchDirectory(await query(tip), now), null);
});

test("watch capacity preserves existing devices and a refused reader can still check once", async t => {
  const { open } = await fixture(t);
  const key = await crypto.subtle.importKey("pkcs8",
    Buffer.from("302e020100300506032b657004220420" + id(6), "hex"), "Ed25519", false, ["sign"]);
  const server = open(({ operation }) => operation.kind === "bootstrap" ? { bootstrap: scope, enrollment } : ({
    ...initial, certified: { ...scope, device: operation.device, signer },
  }));
  assert.equal(await server.advanceStep(scope, { pin: {}, directory: {} }, { login }), true);
  async function query(device) {
    const challenge = await server.statusChallenge(now);
    const message = Buffer.concat([
      Buffer.from("lalia/recovery/status-read\0"),
      Buffer.from(challenge.signature + network + account + authority + "01" + device, "hex"),
    ]);
    const signature = Buffer.from(await crypto.subtle.sign("Ed25519", key, message)).toString("hex");
    return { ...scope, device, challenge, signature };
  }
  const streams = [];
  for (let n = 0; n < 64; n++) {
    const stream = await server.watchStatus(await query(id(n)), now);
    assert.ok(stream);
    streams.push(stream);
  }
  const extra = await query(id(64));
  assert.equal(await server.watchStatus(extra, now), null);
  const empty = { latest: null, evidence: null };
  assert.deepEqual(await server.signedStatus(extra, now), empty);
  const previous = streams.shift().getReader();
  assert.deepEqual(JSON.parse(new TextDecoder().decode((await previous.read()).value)), empty);
  const replacement = await server.watchStatus(await query(id(0)), now);
  assert.ok(replacement);
  assert.deepEqual(await Promise.race([previous.read(), Promise.resolve("still open")]),
    { done: true, value: undefined });
  await replacement.cancel();
  const admitted = await server.watchStatus(await query(id(64)), now);
  assert.ok(admitted);
  await Promise.all([...streams, admitted].map(stream => stream.cancel()));
});

test("unfinished checks cannot spend a login, advance the directory or replace its saved checks", async t => {
  const { open, storage, archive } = await fixture(t);
  const batch = value => new Uint8Array(32).fill(value);
  const keys = checks => checks.load().map(bytes => new Uint8Array(bytes).toHex()).sort();
  const pause = (_, checks) => {
    checks.stage(batch(22));
    throw new MoreRecoveryChecks();
  };
  const submit = verifier => open(verifier).apply(begin, { frontier: initial.frontier }, { now, login });
  await assert.rejects(submit(pause), MoreRecoveryChecks);
  assert.equal(archive.latest(scope), null);
  const notice = await submit(({ saved }, checks) => {
    assert.deepEqual(saved, []);
    assert.deepEqual(keys(checks), []);
    checks.complete(batch(11));
    return initial;
  });
  assert.deepEqual(notice.row, pending.row);
  await assert.rejects(open(pause).apply(stop, {}, { now }), MoreRecoveryChecks);
  assert.deepEqual(archive.latest(scope), notice);
  const advance = () => open(({ saved }, checks) => {
    assert.deepEqual(saved, initial.frontier);
    assert.deepEqual(keys(checks), [id(11)]);
    checks.complete(batch(33));
    return revoked;
  }).advance(scope, {});
  storage.failCommit = true;
  await assert.rejects(advance(), /commit failed/);
  storage.failCommit = false;
  assert.equal(await advance(), true);
  assert.equal(await open(({ saved }, checks) => {
    assert.deepEqual(saved, revoked.frontier);
    assert.deepEqual(keys(checks), [id(33)]);
    return revoked;
  }).apply(stop, {}, { now }), null);
});

async function uploadFixture(t) {
  const { open, storage } = await fixture(t);
  return {
    storage,
    open: verify => open((input, checks) => input.operation.kind === "bootstrap"
      ? { bootstrap: scope, enrollment } : verify(input, checks)),
  };
}

test("an unauthorized reservation never invokes the directory verifier, even after eviction", async t => {
  const { open } = await uploadFixture(t);
  const credentials = { authorization: { ...scope, device, signature: "bad" }, now };
  assert.equal(await open(assert.fail).advanceStep(scope, {}), false);
  assert.equal(await open(assert.fail).advanceStep(scope, {}, credentials), false);
  assert.equal(await open(assert.fail).advance(scope, {}), false);
  assert.equal(await open(() => initial).advanceStep(scope, {}, { login }), true);
  const server = open(assert.fail);
  const other = { ...login, user: { ...login.user, discordId: "999" } };
  assert.equal(await server.advanceStep(scope, {}, { login: other }), false);
  assert.equal(await server.catchUp(scope, other), null);
  assert.equal(await server.status(scope, other), null);
  credentials.authorization.challenge = await server.advanceChallenge(now);
  for (const actor of [null, device, id(88)]) {
    const authorization = { ...credentials.authorization, device: actor, membership: network, tip };
    assert.equal(await server.advanceStep(scope, {}, { authorization, now }), false);
  }
});

test("only a stored device can propose a new upload authority and the result must match", async t => {
  const { open, storage } = await uploadFixture(t);
  const key = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
  const next = new Uint8Array(await crypto.subtle.exportKey("raw", key.publicKey)).toHex();
  const uploaders = { authority, devices: { [device]: next } };
  assert.equal(await open(() => ({ ...initial, uploaders })).advanceStep(scope, {}, { login }), true);
  let checks = 0;
  const server = open(() => {
    if (++checks === 1) throw new MoreRecoveryChecks();
    return advanced; // Right tip, wrong authority.
  });
  async function propose(asDevice) {
    const challenge = await server.advanceChallenge(now);
    const message = Buffer.concat([Buffer.from("lalia/recovery/advance-proof\0"),
      Buffer.from(challenge.signature + network + account + next + (asDevice ? "01" + device : "00")
        + network + advanced.current_tip, "hex")]);
    const signature = new Uint8Array(await crypto.subtle.sign("Ed25519", key.privateKey, message)).toHex();
    const authorization = { network, account, authority: next, device: asDevice ? device : null,
      challenge, membership: network, tip: advanced.current_tip, signature };
    return server.advanceStep(scope, {}, { authorization, now });
  }
  assert.equal(await propose(false), false);
  assert.equal(checks, 0);
  const step = await propose(true);
  assert.ok(step.resume);
  assert.equal(await server.advanceStep(scope, step), false);
  assert.equal(checks, 2);
  assert.equal(storage.sql.exec("SELECT tip FROM recovery_views").toArray()[0].tip, tip);
});

test("an upload continuation is scoped, single-use and lost on eviction without losing work", async t => {
  const { open } = await uploadFixture(t);
  const original = { pin: { network }, directory: { changes: ["signed"] } };
  const verifier = ({ saved, proof }, checks) => {
    assert.deepEqual(saved, []);
    assert.deepEqual(proof, original);
    const count = checks.load()[0]?.byteLength ?? 0;
    if (count < 64) {
      checks.stage(new Uint8Array(count + 32));
      throw new MoreRecoveryChecks();
    }
    return initial;
  };
  const server = open(verifier);
  const submitted = structuredClone(original);
  const first = await server.advanceStep(scope, submitted, { login });
  assert.ok(first.resume);
  submitted.directory.changes.pop();
  assert.equal(await server.advanceStep({ ...scope, account: id(55) }, first), false);
  assert.equal(await server.advanceStep({ ...scope, network: id(56) }, first), false);
  assert.equal(await server.advanceStep(scope, { ...first, directory: {} }), false);
  const second = await server.advanceStep(scope, first);
  assert.ok(second.resume);
  assert.equal(await server.advanceStep(scope, first), false);
  const reopened = open(verifier);
  assert.equal(await reopened.advanceStep(scope, second), false);
  assert.equal(await reopened.advanceStep(scope, original, { login }), true);
});

test("a continuation cannot be entered twice while a step is in flight", async t => {
  const { open } = await uploadFixture(t);
  const gate = Promise.withResolvers();
  let calls = 0;
  const server = open(async () => {
    if (++calls === 1) throw new MoreRecoveryChecks();
    return gate.promise;
  });
  const first = await server.advanceStep(scope, {}, { login });
  const running = server.advanceStep(scope, first);
  assert.equal(await server.advanceStep(scope, first), false);
  assert.equal(await server.advanceStep(scope, { resume: null }), false);
  assert.equal(await server.advanceStep(scope, {}), false);
  assert.equal(await server.advanceStep(scope, {}, { login }), false);
  gate.resolve(initial);
  assert.equal(await running, true);
  assert.equal(calls, 2);
});

test("only another authenticated owner can replace a reserved upload", async t => {
  const { open, storage } = await uploadFixture(t);
  const data = new Uint8Array(512 * 1024 + 32).fill(99);
  const server = open(({ operation }, checks) => {
    if (operation.account === scope.account && checks.load().length) {
      assert.deepEqual(Buffer.concat(checks.load()), Buffer.from(data));
      checks.complete(data);
      return initial;
    }
    checks.stage(operation.account === scope.account ? data : new Uint8Array(32).fill(77));
    throw new MoreRecoveryChecks();
  });
  const first = await server.advanceStep(scope, {}, { login });
  assert.ok(first.resume);
  for (let index = 1; index <= 8; index++) {
    assert.equal(await server.advanceStep({ network: id(index), account: id(100) }, {}), false);
  }
  const rows = () => storage.sql.exec("SELECT slot FROM recovery_check_chunks ORDER BY slot").toArray().map(r => r.slot);
  assert.deepEqual(rows(), ["upload", "upload"]);
  assert.equal(await server.advanceStep(scope, {}, { login: { ...login, session: {} } }), false);
  assert.equal(await server.advanceStep(scope, {}, { login }), true);
  assert.equal(await server.advanceStep(scope, first), false);
  assert.deepEqual(rows(), ["active", "active"]);
});

test("an abandoned upload does not fence a revocation extending the stored directory", async t => {
  const { open, storage } = await uploadFixture(t);
  const server = open(({ operation, proof, saved }, checks) => {
    if (operation.kind === "catch_up") return { ...initial, certified: { read_directory: true } };
    if (proof.bulk) {
      if (saved[0] === revoked.frontier[0]) return null;
      checks.stage(new Uint8Array(32).fill(77));
      throw new MoreRecoveryChecks();
    }
    assert.equal(checks.load().length, 0);
    return proof.directory.changes.length ? revoked : initial;
  });
  assert.equal(await server.advanceStep(scope, { directory: { changes: [] } }, { login }), true);
  const held = await server.advanceStep(scope, { bulk: true }, { login });
  assert.ok(held.resume);
  const delta = { base: tip, changes: ["revocation"] };
  assert.equal(await server.advanceStep(scope, delta), true);
  assert.equal(await server.advanceStep(scope, held), false);
  assert.equal(storage.sql.exec("SELECT tip FROM recovery_views").toArray()[0].tip, revoked.current_tip);
});

test("old-code cancellation cannot ignore a verified loss of authority", async t => {
  const { open, start, archive } = await fixture(t);
  const first = await start();
  const server = open(({ saved, proof }) => {
    if (proof.directory === "removed") return revoked;
    return saved.includes(revoked.frontier[0]) ? null : initial;
  });
  assert.equal(await server.apply(stop, { directory: "removed" }, { now }), null);
  assert.equal(await server.apply(stop, null, { now }), null);
  assert.deepEqual(archive.latest(scope), first);
});

test("a changed authority while signing fences the commit even with the same pending notice", async t => {
  const { storage, open, start, archive } = await fixture(t);
  const first = await start();
  const signing = Promise.withResolvers();
  let verified = false;
  const observed = {
    transactionSync(fn) {
      const result = storage.transactionSync(fn);
      verified = true;
      return result;
    },
    sql: {
      exec(query, ...args) {
        const cursor = storage.sql.exec(query, ...args);
        // After verification's transaction, the store checks the tip and
        // starts WebCrypto signing synchronously before yielding to us.
        if (verified && /\bFROM\s+recovery_views\b/i.test(query)) signing.resolve();
        return cursor;
      },
    },
  };
  const server = open(({ saved, proof }) => {
    if (proof.directory === "before") {
      assert.deepEqual(saved, initial.frontier);
      return advanced;
    }
    assert.deepEqual(saved, advanced.frontier);
    return { ...revoked, certified: { ...scope, authority: id(51) } };
  }, observed);
  const cancellation = server.apply(stop, { directory: "before" }, { now });
  await signing.promise;
  // A second check of the same code discovers a rotation. It updates the
  // view but cannot itself cancel or supersede the pending notice.
  assert.equal(await server.apply(stop, { directory: "after" }, { now }), null);
  assert.equal(await cancellation, null);
  assert.deepEqual(archive.latest(scope), first);
  assert.equal(archive.nextNotification(), null);
});

test("client fields cannot supply the actor, enrollment, login, clock or verified tip", async t => {
  const { open, archive, start } = await fixture(t);
  const claims = { ...initial, login, fresh_discord_match: true, now, verified_tip: tip };
  const server = open(input => {
    assert.equal(input.service, service);
    assert.deepEqual(input.proof, claims);
    return initial;
  });
  for (const [key, value] of Object.entries(claims)) {
    assert.equal(await server.apply({ ...begin, [key]: value }, claims, { now, login }), null, key);
  }
  assert.equal(await server.apply(begin, claims, { now }), null);
  for (const view of [
    null, { ...initial, certified: null },
    { ...initial, certified: { ...initial.certified, signer: cancel.other.signer } },
    { ...initial, enrollment: { ...enrollment, link: id(99) } },
    { ...initial, enrollment: { ...enrollment, service: id(99) } },
  ]) {
    assert.equal(await open(() => view).apply(begin, claims, { now, login }), null);
  }
  assert.equal(archive.nextNotification(), null);
  await start(); // The exact signed request can still use the unspent login.
});

test("only the verifier can supply the offline successor", async t => {
  const { open, start, archive } = await fixture(t);
  const first = await start();
  const successor = id(51);
  const reset = { ...revoked, certified: { ...scope, successor } };
  const claims = { old_code: true, successor: request.replacement, certified: reset.certified, now: now + 1 };
  assert.equal(await open(() => advanced).apply(recover, claims, { now }), null);
  const server = open(() => reset);
  for (const [key, value] of Object.entries(claims)) {
    assert.equal(await server.apply({ ...recover, [key]: value }, claims, { now }), null, key);
  }
  assert.deepEqual(archive.latest(scope), first);
  const result = await server.apply(recover, claims, { now });
  assert.equal(result.row.phase, "superseded");
  assert.equal(result.row.successor, successor);
  assert.equal(result.row.changed, now);
  assert.deepEqual(await server.apply(recover, {}, { now }), result);
});

test("advancing persists only verified evidence, with catch-up restricted to the linked owner", async t => {
  const { open, start } = await fixture(t);
  await start();
  const proof = { pin: { network }, directory: { changes: ["a".repeat(530000), "b"] } };
  for (const invalid of [
    { ...advanced, network: id(80) }, { ...advanced, account: id(81) },
    { ...advanced, enrollment: { ...enrollment, service: id(82) } },
  ]) {
    assert.equal(await open(() => invalid).advance(scope, proof), false);
  }
  const server = open(({ saved, operation }) => {
    assert.equal(operation.kind, "observe");
    assert.deepEqual(saved, initial.frontier);
    return { ...advanced, certified: null };
  });
  assert.equal(await server.advance(scope, { ...proof, frontier: [] }), true);
  const reopened = open(({ saved, proof: supplied, operation }) => {
    assert.equal(operation.kind, "catch_up");
    assert.deepEqual(saved, advanced.frontier);
    assert.deepEqual(supplied, proof);
    return { ...advanced, certified: { read_directory: true } };
  });
  assert.equal(await open(() => advanced).catchUp(scope, login), null);
  assert.equal(await reopened.catchUp(scope, null), null);
  const other = { ...login, user: { ...login.user, discordId: "999" } };
  assert.equal(await reopened.catchUp(scope, other), null);
  assert.deepEqual(await reopened.catchUp(scope, login), proof);
});

test("a different live Discord login cannot retrieve replacement status", async t => {
  const { open, db } = await fixture(t);
  const server = open(({ operation }) => operation.kind === "catch_up"
    ? { ...initial, certified: { read_directory: true } } : { ...initial, reader: { read_directory: true } });
  await server.apply(begin, { frontier: initial.frontier }, { now, login });
  const other = { user: { id: "other", discordId: "999" }, session: { id: "other", userId: "other" } };
  db.exec(`
    INSERT INTO user(id,name,email,emailVerified,recoveryBlocked,discordId,createdAt,updatedAt)
      VALUES ('other','Other','other@example.org',0,1,'999',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP);
    INSERT INTO account(id,accountId,providerId,userId,createdAt,updatedAt)
      VALUES ('other','999','discord','other',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP);
    INSERT INTO session(id,userId,token,discordSignIn,createdAt,updatedAt,expiresAt)
      VALUES ('other','other','other',1,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,datetime('now','+1 day'))`);
  assert.equal(await server.status(scope, other), null);
  assert.deepEqual((await server.status(scope, login)).latest, pending);
});

for (const race of ["cancellation", "removal"]) {
  test(`a concurrent ${race} fences status retrieval even after owner authentication`, async t => {
    const { open } = await fixture(t);
    const proof = { pin: { network }, directory: {}, frontier: initial.frontier };
    const first = await open(() => initial).apply(begin, proof, { now, login });
    assert.equal(first.row.phase, "pending");
    const entered = Promise.withResolvers();
    const finish = Promise.withResolvers();
    const server = open(({ operation, proof: stored }) => {
      assert.equal(operation.kind, "receipt");
      assert.deepEqual(operation.reader, { kind: "catch_up", network, account });
      assert.deepEqual(operation.request, request);
      assert.deepEqual(stored, proof);
      entered.resolve();
      return finish.promise;
    });
    assert.equal(await server.status(scope, null), null);
    const reading = server.status(scope, login);
    await entered.promise;
    if (race === "cancellation") {
      const result = await open(() => initial).apply(stop, proof, { now });
      assert.equal(result.row.phase, "cancelled");
    } else {
      assert.equal(await open(() => revoked).advance(scope, proof), true);
    }
    finish.resolve({ ...initial, reader: { read_directory: true } });
    assert.equal(await reading, null);
  });
}
