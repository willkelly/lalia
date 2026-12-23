// Synthetic inputs from roster::signin::tests::service::sign_in_fixture.
// Never use the fixed test key in a coordinator.
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { createHash, createPrivateKey, createPublicKey } from "node:crypto";
import { once } from "node:events";
import { existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createServer, connect } from "node:net";
import { get } from "node:http";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { RecoveryAuthority } from "../recovery-authority.mjs";
import { RecoveryObject } from "../recovery-object.mjs";
import { relayRoute } from "../recovery-enrollment.mjs";
import { accountRecovery, nativeDevice } from "../recovery-router.mjs";
import { MoreRecoveryChecks, recoveryVerifier } from "../recovery-wasm.mjs";
import { sealRemoval } from "../rekey.mjs";
import { relayAccess } from "../worker.mjs";
import { recoveryMigrations } from "./migrations.mjs";
import { recoveryStorage } from "./recovery-storage.mjs";

const { LALIA_SIGN_IN, LALIA_RECOVERY_AUTHORITY, LALIA_RECOVERY_WASM } = process.env;
const { input, expected, admission, links, reports } = JSON.parse(readFileSync(LALIA_SIGN_IN));
const wasm = recoveryVerifier(new WebAssembly.Module(readFileSync(LALIA_RECOVERY_WASM)));
const rekey = new WebAssembly.Module(readFileSync(join(dirname(LALIA_RECOVERY_WASM), "lalia_rekey.wasm")));
assert.deepEqual(WebAssembly.Module.imports(rekey), []);
const signer = () => crypto.subtle.importKey("pkcs8",
  Uint8Array.fromHex("302e020100300506032b657004220420" + "56".repeat(32)),
  "Ed25519", false, ["sign"]);

function certify(operation, context = input) {
  const request = { ...context, operation };
  const native = JSON.parse(execFileSync(LALIA_RECOVERY_AUTHORITY, [], { input: JSON.stringify(request) }));
  const view = wasm(request);
  assert.deepEqual(view, native);
  return view?.certified;
}

test("browser HPKE agrees with the native survivor and recovery vector", () => {
  const { memory, rekey_input, rekey_seal } = new WebAssembly.Instance(rekey).exports;
  assert.equal(rekey_input(0xffffffff), 0);
  assert.ok(rekey_input(256));
  const start = rekey_input(2);
  for (let i = 1; i <= 15; i++) {
    let bits = Buffer.alloc(32, i);
    if ([7, 9, 11].includes(i)) {
      const key = createPrivateKey({
        key: Buffer.concat([Buffer.from("302e020100300506032b656e04220420", "hex"), bits]),
        type: "pkcs8", format: "der",
      });
      bits = Buffer.from(createPublicKey(key).export({ format: "jwk" }).x, "base64url");
    }
    new Uint8Array(memory.buffer, start + (i - 1) * 32, 32).set(bits);
  }
  const out = rekey_seal();
  assert.ok(out);
  assert.equal(createHash("sha256").update(new Uint8Array(memory.buffer, out, 336)).digest("hex"),
    "7a831d01ccc1c298ae03d5403090bc753ef0615a036c0d4df317870e311e580a");
  assert.equal(rekey_seal(), 0);
});

test("WebCrypto signs exactly the reconstructed native sign-in receipt", async () => {
  const { operation } = input;
  const { message, prefix, endpoint, attempt } = certify(operation);
  assert.equal(endpoint, Uint8Array.from(operation.request.device.endpoint).toHex());
  assert.equal(attempt, operation.request.attempt);
  const key = await signer();
  const signature = await crypto.subtle.sign("Ed25519", key, Uint8Array.fromHex(message));
  const receipt = prefix + new Uint8Array(signature).toHex();
  assert.equal(receipt, expected);
  const check = { ...operation, phase: "check", receipt };
  const { changes, next_tip } = certify(check);
  assert.equal(changes.length, 1);
  assert.equal(Uint8Array.from(changes[0].wire).toHex(), receipt);
  const proof = { ...input.proof, directory: { ...input.proof.directory, changes } };
  const observe = { kind: "observe", account: operation.request.account, network: operation.request.network };
  const updated = { ...input, operation: observe, proof };
  assert.equal(wasm(updated).current_tip, next_tip);
  certify(observe, updated);
  assert.equal(certify({ ...check, expires: check.expires - 1 }), null);
  assert.equal(certify({ ...check, receipt: receipt.slice(0, -2) }), null);
});

test("WebCrypto and independent native replay agree on the service admission", async () => {
  const { request } = admission;
  const offer = { ...admission, phase: "offer", request: { network: request.network, account: request.account } };
  assert.equal(certify(offer).predicate, Uint8Array.from(request.guest.predicate).toHex());
  assert.equal(certify({ ...offer, role: "333" }), null);
  const { message, prefix, account, prior_links } = certify(admission);
  assert.deepEqual(prior_links, [wasm(input).enrollment.link]);
  const signature = await crypto.subtle.sign("Ed25519", await signer(), Uint8Array.fromHex(message));
  const receipt = prefix + new Uint8Array(signature).toHex();
  const check = { ...admission, phase: "check", receipt };
  const { change, next_tip } = certify(check);
  assert.equal(certify({ ...check, receipt: expected }), null);
  const { pin, directory } = input.proof;
  const proof = { pin, directory: { ...directory, changes: [change] } };
  const replay = { ...input, proof, saved: [change.id] };
  const owner = { kind: "catch_up", account, network: request.network };
  assert.equal(wasm({ ...replay, operation: owner }).current_tip, next_tip);
  assert.equal(certify(owner, replay).read_directory, true);
  assert.equal(certify({ kind: "admit", phase: "resume", request }, replay).account, account);
  assert.equal(certify(admission, replay), null);
});

test("stale authority and caller-supplied signing inputs yield no message", () => {
  const { operation, proof, saved } = input;
  assert.equal(certify(operation, { ...input, saved: [] }), null);
  assert.equal(certify(operation, { ...input, proof: { ...proof, frontier: saved } }), null);
  assert.equal(certify(operation, { ...input, service: "00".repeat(32) }), undefined);
  for (const change of [
    { issued: operation.expires }, { expires: operation.expires + 1 },
    { message: expected }, { prefix: expected }, { phase: "check" },
  ]) assert.equal(certify({ ...operation, ...change }), null);
});

async function setup(t) {
  const storage = recoveryStorage(t);
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  db.exec(recoveryMigrations.join("\n"));
  const { service, proof, operation: { request } } = input;
  const { network, account } = request;
  const { enrollment } = wasm(input);
  const user = { id: "member", discordId: "123456789012345678" };
  db.prepare(`INSERT INTO user(id,name,email,emailVerified,recoveryBlocked,discordId,createdAt,updatedAt)
    VALUES ('member','Member','member@example.org',0,1,?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(user.discordId);
  db.prepare(`INSERT INTO account(id,accountId,providerId,userId,createdAt,updatedAt)
    VALUES ('discord',?,'discord','member',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(user.discordId);
  db.prepare(`INSERT INTO recovery_challenges(sessionId,discordId,service,nonce,signature)
    VALUES ('signup',?,?,'nonce','unused')`).run(user.discordId, service);
  db.prepare(`INSERT INTO recovery_enrollments(network,root,revision,service,proof,nonce,link,signature,discordId,sessionId)
    VALUES (?,?,?,?,'unused','nonce',?,'unused',?,'signup')`).run(
    Uint8Array.from(proof.pin.network).toHex(), Uint8Array.from(proof.pin.initial_key).toHex(),
    enrollment.revision, service, enrollment.link, user.discordId);
  function login() {
    const id = crypto.randomUUID();
    db.prepare(`INSERT INTO session(id,userId,token,discordSignIn,createdAt,updatedAt,expiresAt)
      VALUES (?,'member',?,1,datetime('now','-3 minutes'),CURRENT_TIMESTAMP,datetime('now','+1 hour'))`).run(id, id);
    return { user, session: { id, userId: user.id } };
  }
  const privateKey = await signer();
  const open = (certify = wasm) => new RecoveryAuthority({ storage, db, service, privateKey, certify });
  const authority = open();
  const owner = login();
  assert.equal(await authority.signInDevice(request, owner), null);
  assert.equal(await authority.advanceStep({ network, account }, proof, { login: owner, membership: network }), true);
  return { db, storage, request, login, owner, open };
}

test("one confirmed login publishes exactly the device the installer can independently replay", async t => {
  const { db, request, login, owner, open } = await setup(t);
  const operations = [];
  const authority = open((input, checks) => {
    if (input.operation.kind === "sign_in" && input.operation.phase === "issue") operations.push(input.operation);
    return wasm(input, checks);
  });
  for (const change of [{ message: expected }, { tip: "00".repeat(32) }, { device: {} }]) {
    assert.equal(await authority.signInDevice({ ...request, ...change }, owner), null);
  }
  operations.length = 0;
  const packets = [request, { ...request, attempt: "42".repeat(32) }];
  const results = await Promise.all(packets.map(packet => authority.signInDevice(packet, owner)));
  assert.equal(results.filter(Boolean).length, 1);
  const index = results.findIndex(Boolean);
  const result = results[index];
  assert.deepEqual(Object.keys(result), ["receipt"]);
  const operation = operations.find(op => op.request.attempt === packets[index].attempt);
  const deadline = db.prepare("SELECT (unixepoch(createdAt)+600)*1000 AS ms FROM session WHERE id=?")
    .get(owner.session.id).ms;
  assert.equal(operation.expires, deadline);
  const { changes } = certify({ ...operation, phase: "check", ...result });
  assert.equal(await open().signInDevice(request, owner), null);
  const fresh = login();
  assert.equal(await open().signInDevice(operation.request, fresh), null);
  assert.equal(await open().signInDevice({ ...request, attempt: "43".repeat(32) }, fresh), null);
  const proof = await open().catchUp(request, fresh);
  assert.deepEqual(proof.directory.changes, changes);
  assert.equal(await open().advance(request, input.proof), false);
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='sign_in'").get().n, 1);
});

test("a failed device publication releases nothing and permits only the original keys on retry", async t => {
  const { db, storage, request, login, owner, open } = await setup(t);
  const endpoint = Uint8Array.from(request.device.endpoint).toHex();
  assert.equal(await relayRoute(db, input.service, endpoint), null);
  db.exec(`CREATE TRIGGER block_route BEFORE INSERT ON relay_directory
    BEGIN SELECT RAISE(ABORT, 'routing unavailable'); END`);
  await assert.rejects(open().signInDevice(request, owner), /routing unavailable/);
  db.exec("DROP TRIGGER block_route");
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='sign_in'").get().n, 0);
  storage.failCommit = true;
  await assert.rejects(open().signInDevice(request, owner), /commit failed/);
  storage.failCommit = false;
  const route = await relayRoute(db, input.service, endpoint);
  assert.equal(route.account, request.account);
  assert.equal(open().relayAllowed(route), false);
  const fresh = login();
  assert.deepEqual(await open().catchUp(request, fresh), input.proof);
  assert.equal(await open().signInDevice(request, owner), null);
  const attempts = await Promise.all([fresh, login()].map(who => open().signInDevice(request, who)));
  assert.equal(attempts.filter(Boolean).length, 1);
  assert.equal(open().relayAllowed(route), true);
  assert.equal(open().relayAllowed({ ...route, link: "00".repeat(32) }), false);
  assert.equal(open().relayAllowed({ ...route, revision: "00".repeat(32) }), false);
  const claims = db.prepare("SELECT binding,device FROM recovery_logins WHERE kind='sign_in'").all();
  assert.equal(claims.length, 2);
  assert.deepEqual(claims[0], claims[1]);
  const proof = await open().catchUp(request, login());
  assert.equal(Uint8Array.from(proof.directory.changes[0].wire).toHex(), attempts.find(Boolean).receipt);
});

test("a changed roster or suspended login during verification cannot receive a grant", async t => {
  for (const change of ["suspend", "tip", "unconfirm"]) {
    const { db, storage, request, owner, open } = await setup(t);
    const authority = open((input, checks) => {
      const facts = wasm(input, checks);
      if (input.operation.kind !== "observe") return facts;
      assert.notEqual(facts.current_tip, request.tip);
      if (change === "suspend") db.exec("UPDATE user SET suspended=1");
      else if (change === "unconfirm") storage.sql.exec("DELETE FROM recovery_confirmed");
      else storage.sql.exec("UPDATE recovery_views SET tip=?", "fe".repeat(32));
      return facts;
    });
    assert.equal(await authority.signInDevice(request, owner), null);
    assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='sign_in'").get().n, 0);
  }
});

test("an independent directory advance wins over an in-flight device publication", async t => {
  const { db, request, owner, open } = await setup(t);
  const entered = Promise.withResolvers(), resume = Promise.withResolvers();
  const stalled = open(async (context, checks) => {
    const result = wasm(context, checks);
    if (context.operation.kind === "observe") {
      entered.resolve();
      await resume.promise;
    }
    return result;
  });
  const { message, prefix } = certify(admission);
  const signature = await crypto.subtle.sign("Ed25519", await signer(), Uint8Array.fromHex(message));
  const receipt = prefix + new Uint8Array(signature).toHex();
  const { change } = certify({ ...admission, phase: "check", receipt });
  const proof = structuredClone(input.proof);
  proof.directory.changes.push(change);
  const pending = stalled.signInDevice(request, owner);
  await Promise.race([entered.promise, pending.then(() => assert.fail("publication never reached verification"))]);
  try {
    assert.equal(await open().advance(request, proof), true);
  } finally {
    resume.resolve();
  }
  assert.equal(await pending, null);
  assert.deepEqual(await open().catchUp(request, owner), proof);
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='sign_in'").get().n, 0);
});

async function routed(t) {
  const { db, storage, request, owner, login } = await setup(t);
  const origin = "https://auth.wilk.dev";
  const env = {
    PUBLIC_ORIGIN: origin, AUTH_DB: db, RECOVERY_SERVICE: input.service,
    RECOVERY_SIGNING_KEY: "302e020100300506032b657004220420" + "56".repeat(32),
  };
  const object = new RecoveryObject({ storage }, env, wasm);
  let calls = 0;
  const ctx = { exports: { Recovery: { getByName(name) {
    assert.equal(name, `${origin}:${request.network}:${request.account}`);
    calls++;
    return object;
  } } } };
  const post = (path, body, headers) => new Request(origin + path, {
    method: "POST", headers: { "Content-Type": "application/json", ...headers }, body: JSON.stringify(body),
  });
  const browser = (body, who = owner) => accountRecovery(post("/account/recovery", body, { Origin: origin }), env, ctx, who);
  const locate = (body, headers) => nativeDevice(post("/native/directory", body, headers), env, ctx);
  const redeem = (body, headers) => nativeDevice(post("/native/device", body, headers), env, ctx);
  return { browser, locate, redeem, request, origin, owner, storage, login, db, calls: () => calls };
}

const removal = (view, target) => sealRemoval(rekey, view, target);

test("network pages use an exclusive cursor and require the same fresh owner on each read", async t => {
  const { browser, db, owner, request: { network, account } } = await routed(t);
  const { link } = wasm(input).enrollment;
  const insert = db.prepare("INSERT INTO native_directory(link, genesis, account) VALUES (?, ?, ?)");
  const expected = [{ network, account }];
  for (let i = 0; i < 34; i++) {
    const id = i.toString(16).padStart(64, "0");
    insert.run(link, network, id);
    expected.push({ network, account: id });
  }
  expected.sort((a, b) => a.account.localeCompare(b.account));
  const page = after => browser({ kind: "linked_accounts", after });
  const first = await (await page("")).json();
  assert.equal(first.accounts.length, 32);
  const last = await (await page(first.after)).json();
  assert.equal(last.after, null);
  assert.deepEqual([...first.accounts, ...last.accounts], expected);
  assert.equal((await page(first.after.slice(1))).status, 403);
  const review = { kind: "devices", network, account };
  const view = await (await browser(review)).json();
  const request = removal(view, view.devices[0].device);
  const body = { kind: "revoke_device", network, account, request };
  assert.equal((await browser({ ...body, network: "00".repeat(32) })).status, 400);
  db.prepare("UPDATE session SET createdAt=datetime('now','-11 minutes') WHERE id=?").run(owner.session.id);
  assert.equal((await page(first.after)).status, 403);
  assert.equal((await browser(review)).status, 403);
  assert.equal((await browser(body)).status, 403);
});

test("an offline device receives only its cut and ancestors, once, even after later changes", async t => {
  const { open, request, login, owner } = await setup(t);
  const { network, account, tip } = request;
  const authority = open();
  const [{ device, endpoint }] = (await authority.devices(request, owner)).devices;
  assert.ok(await authority.signInDevice(request, login()));
  const remove = async target => {
    const view = await authority.devices(request, owner);
    assert.ok(await authority.revokeDevice(removal(view, target), login()));
  };
  await remove(device);
  const { directory } = await authority.catchUp(request, owner);
  assert.equal(directory.changes.length, 2);
  await remove((await authority.devices(request, owner)).devices[0].device);
  assert.equal((await authority.catchUp(request, owner)).directory.changes.length, 3);
  const challenge = await authority.statusChallenge(1000);
  const key = await crypto.subtle.importKey("pkcs8",
    Buffer.from("302e020100300506032b657004220420" + "29".repeat(32), "hex"), "Ed25519", false, ["sign"]);
  const message = Buffer.concat([Buffer.from("lalia/recovery/directory-read\0"),
    Buffer.from(challenge.signature + network + account + endpoint + tip, "hex")]);
  const signature = Buffer.from(await crypto.subtle.sign("Ed25519", key, message)).toString("hex");
  const read = { network, account, endpoint, tip, challenge, signature };
  assert.equal(await authority.watchDirectory({ ...read, tip: account }, 1001), null);
  const stream = await authority.watchDirectory(read, 1001);
  assert.deepEqual(JSON.parse(await new Response(stream).text()), directory);
  assert.equal(await authority.watchDirectory(read, 1001), null);
});

test("only the linked browser can review and publish a last-device cut, including after lost delivery", async t => {
  const { browser, request: { network, account }, db, login, owner } = await routed(t);
  const review = { kind: "devices", network, account };
  const routes = { kind: "linked_accounts", after: "" };
  assert.deepEqual(await (await browser(routes)).json(), { accounts: [{ network, account }], after: null });
  const view = await (await browser(review)).json();
  assert.equal(view.devices.length, 1);
  const [{ device, endpoint, signup }] = view.devices;
  assert.equal(signup, true);
  assert.equal(view.replace_account_key, false);
  const request = removal(view, device);
  assert.notEqual(removal(view, device).public, request.public);
  assert.equal(request.wraps, "");
  assert.throws(() => removal(view, "00".repeat(32)));
  assert.throws(() => removal({ ...view, recovery: { ...view.recovery, recipient: "00".repeat(32) } }, device));
  const body = { kind: "revoke_device", network, account, request };
  const wrong = { ...owner, user: { ...owner.user, discordId: "999" } };
  for (const action of [routes, review, body]) assert.equal((await browser(action, wrong)).status, 403);
  assert.equal((await browser({ ...body, heads: [] })).status, 400);
  assert.equal((await browser({ ...body, request: { ...request, recovery: "" } })).status, 403);
  const reply = await browser(body);
  assert.equal(reply.status, 200);
  const result = await reply.json();
  const receipt = Uint8Array.from(result.change.wire).toHex();
  const checked = certify({ kind: "revoke_device", phase: "check", request, heads: [], receipt });
  assert.deepEqual(result.change, checked.change);
  const after = await (await browser(review, login())).json();
  assert.equal(after.tip, checked.next_tip);
  assert.equal(after.replace_account_key, true);
  assert.deepEqual(after.devices, []);
  assert.deepEqual(await (await browser(body)).json(), result);
  assert.deepEqual(await (await browser(body, login())).json(), result);
  assert.equal((await browser(body, wrong)).status, 403);
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='revoke_device'").get().n, 1);
  assert.equal((await relayRoute(db, input.service, endpoint)).account, account);
});

test("signed owner observations retain two forks, advance monotonically and enter the exact cut", async t => {
  const { db, request, owner, open, storage } = await setup(t);
  const { network, account } = request;
  const list = () => open().devices(request, owner);
  const { device } = reports[0];
  const count = async () => (await list()).devices[0].witnesses;
  assert.equal(await count(), 0);
  const observe = report => open().observeHeads(report, 1001);
  assert.equal(await open().observeHeads(reports[0], 1000 + 300000), false);
  assert.equal(await open().observeHeads(reports[0], 999), false);
  for (const edit of [
    { signature: expected }, { tip: "00".repeat(32) }, { heads: reports[1].heads },
    { heads: [{ ...reports[0].heads[0], sequence: 2 }] }, { device: "00".repeat(32) },
  ]) assert.equal(await observe({ ...reports[0], ...edit }), false);
  assert.equal(await observe(reports[0]), true);
  assert.equal(await observe(reports[0]), false);
  assert.equal(await count(), 1);
  for (const report of reports.slice(1, 3)) {
    assert.equal(await observe(report), true);
    assert.equal(await count(), 2);
  }
  const packet = removal(await list(), device);
  const raced = open(async (context, checks) => {
    if (context.operation.phase === "check") assert.equal(await observe(reports[3]), true);
    return wasm(context, checks);
  });
  const route = await relayRoute(db, input.service, (await list()).devices[0].endpoint);
  assert.equal(open().relayAllowed(route), true);
  const cut = await raced.revokeDevice(packet, owner);
  assert.ok(cut);
  assert.equal(await observe(reports[4]), false);
  assert.equal(open().relayAllowed(route), false);
  assert.equal(storage.sql.exec("SELECT count(*) AS n FROM recovery_heads").toArray()[0].n, 0);
  const receipt = Uint8Array.from(cut.change.wire).toHex();
  const heads = [...reports[1].heads, ...reports[0].heads];
  const op = { kind: "revoke_device", phase: "check", request: packet, heads, receipt };
  assert.deepEqual(certify(op).change, cut.change);
  assert.equal(certify({ ...op, heads: reports[3].heads }), null);
  assert.equal(certify({ ...op, heads: [] }), null);
  assert.equal(certify({ ...op, heads: reports[0].heads }), null);
  assert.deepEqual((await open().catchUp({ network, account }, owner)).directory.changes, [cut.change]);
  // A different object learning the signed cut via ordinary sync must
  // retire the target's evidence just like the original issuer.
  const peer = await setup(t);
  assert.ok(await peer.open().observeHeads(reports[0], 1001));
  assert.ok(await peer.open().advance(request, await open().catchUp(request, owner)));
  assert.equal(peer.storage.sql.exec("SELECT count(*) AS n FROM recovery_heads").toArray()[0].n, 0);
  assert.equal(await peer.open().observeHeads(reports[1], 1001), false);
});

test("a full witness budget refuses a whole valid report without losing earlier evidence", async t => {
  const { open, storage: { sql }, owner, request } = await setup(t);
  const { network, account, device } = reports[0];
  // Seed the other reporting slots at the exact union limit. Use the
  // real ticket, native header and verifier for the incoming observation.
  for (let i = 1; i <= 256; i++) {
    const id = i.toString(16).padStart(64, "0");
    sql.exec("INSERT INTO recovery_heads VALUES (?,?,?,?,?,?,?,?)", network, account, device, id, network, 1, id, "{}");
  }
  assert.equal(await open().observeHeads(reports[0], 1001), false);
  assert.equal((await open().devices(request, owner)).devices[0].witnesses, 256);
  sql.exec("DELETE FROM recovery_heads WHERE reporter = ?", "0".repeat(63) + "1");
  assert.equal(await open().observeHeads(reports[0], 1001), true);
  assert.equal((await open().devices(request, owner)).devices[0].witnesses, 256);
});

test("changed survivor sets, failed publication and competing removals cannot release a second rotation", async t => {
  const { db, storage, request, login, owner, open } = await setup(t);
  const initial = await open().devices(request, owner);
  const device = initial.devices[0].device;
  assert.ok(await open().signInDevice(request, login()));
  assert.equal(await open().revokeDevice(removal(initial, device), owner), null);
  const current = await open().devices(request, owner);
  assert.equal(current.devices.length, 2);
  const packet = removal(current, device);
  assert.equal(await open().revokeDevice({ ...packet, wraps: "" }, owner), null);
  storage.failCommit = true;
  await assert.rejects(open().revokeDevice(packet, owner), /commit failed/);
  storage.failCommit = false;
  assert.deepEqual(await open().devices(request, login()), current);
  assert.equal(await open().revokeDevice(packet, owner), null);
  const attempts = await Promise.all([packet, removal(current, device)].map(p => open().revokeDevice(p, login())));
  assert.equal(attempts.filter(Boolean).length, 1);
  const result = attempts.find(Boolean);
  assert.deepEqual(await open().revokeDevice(packet, login()), result);
  const next = await open().devices(request, login());
  assert.deepEqual(next.devices, current.devices.filter(d => d.device !== device));
  assert.equal((await open().catchUp(request, login())).directory.changes.length, 2);
  db.exec("UPDATE user SET suspended=1");
  assert.equal(await open().devices(request, owner), null);
  assert.equal(await open().revokeDevice(packet, owner), null);
});

async function credentials(browser, invitation, service) {
  const redirect_uri = "http://127.0.0.1:49321/lalia";
  const code_verifier = crypto.getRandomValues(new Uint8Array(32)).toBase64({ alphabet: "base64url", omitPadding: true });
  const code_challenge = Buffer.from(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(code_verifier)))
    .toString("base64url");
  const { code } = await (await browser({ kind: "native_code", code_challenge_method: "S256",
    code_challenge, redirect_uri, invitation, service })).json();
  assert.ok(code);
  return { code, redirect_uri, code_verifier };
}

async function admissionFlow(t, { fresh = false, guestVerifier } = {}) {
  const { db, storage, request: { network, account }, login: ownerLogin, open } = await setup(t);
  const { service } = input;
  const origin = "https://auth.wilk.dev";
  const env = {
    PUBLIC_ORIGIN: origin, AUTH_DB: db, RECOVERY_SERVICE: service,
    RECOVERY_SIGNING_KEY: "302e020100300506032b657004220420" + "56".repeat(32),
    DISCORD_GUILD_ID: admission.guild, DISCORD_ROLE_ID: admission.role,
    DISCORD_ADMISSION: `${network}:${account}:${admission.delegation}`,
  };
  const user = { id: "guest", discordId: "123456789012345679" };
  const guest = certify(admission);
  db.prepare(`INSERT INTO user(id,name,email,emailVerified,recoveryBlocked,discordId,createdAt,updatedAt)
    VALUES ('guest','Guest','guest@example.org',0,1,?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(user.discordId);
  db.prepare(`INSERT INTO account(id,accountId,providerId,userId,createdAt,updatedAt)
    VALUES ('guest-discord',?,'discord','guest',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(user.discordId);
  if (!fresh) {
    db.prepare(`INSERT INTO recovery_challenges(sessionId,discordId,service,nonce,signature)
      VALUES ('other',?,?,'guest-nonce','unused')`).run(user.discordId, service);
    db.prepare(`INSERT INTO recovery_enrollments(network,root,revision,service,proof,nonce,link,signature,discordId,sessionId)
      VALUES (?,?,?,?,'unused','guest-nonce',?,'unused',?,'other')`).run(
      Uint8Array.from(input.proof.pin.network).toHex(), Uint8Array.from(admission.request.guest.proof.root).toHex(),
      guest.enrollment.revision, service, guest.enrollment.link, user.discordId);
  }
  const guestStorage = recoveryStorage(t);
  const liveGuest = guestVerifier && new RecoveryObject({ storage: guestStorage }, env, guestVerifier);
  const post = (path, body, headers) => new Request(origin + path, {
    method: "POST", headers: { "Content-Type": "application/json", ...headers }, body: JSON.stringify(body),
  });
  let confirm = true;
  const ctx = { exports: { Recovery: { getByName(name) {
    // Reopen both objects between calls. No remembered projection or
    // in-flight state can complete an interrupted first installation.
    if (name === `${origin}:${network}:${account}`) return new RecoveryObject({ storage }, env, wasm);
    if (fresh || name === `${origin}:${network}:${returning}`) assert.ok(name.startsWith(`${origin}:${network}:`));
    else assert.equal(name, `${origin}:${network}:${guest.account}`);
    if (!confirm) return { fetch: () => new Response(null, { status: 503 }) };
    return liveGuest ?? new RecoveryObject({ storage: guestStorage }, env, wasm);
  } } } };
  function browser(role = true) {
    const id = crypto.randomUUID();
    db.prepare(`INSERT INTO session(id,userId,token,discordSignIn,discordRole,createdAt,updatedAt,expiresAt)
      VALUES (?,'guest',?,1,?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,datetime('now','+1 hour'))`)
      .run(id, id, role ? `${user.discordId}:111:222` : null);
    const identity = { user, session: { id, userId: user.id } };
    return body => accountRecovery(post("/account/recovery", body, { Origin: origin }), env, ctx, identity);
  }
  const login = role => credentials(browser(role));
  const locate = body => nativeDevice(post("/native/directory", body), env, ctx);
  const admit = (body, request = admission.request, headers) =>
    nativeDevice(post("/native/admit", { ...body, request }, headers), env, ctx);
  const send = (path, body) => nativeDevice(post(path, body), env, ctx);
  let returning;
  function enrollOther() {
    const other = certify(links.other);
    returning = other.account;
    db.prepare(`INSERT INTO recovery_challenges(sessionId,discordId,service,nonce,signature)
      VALUES ('fresh',?,?,'fresh-nonce','unused')`).run(user.discordId, service);
    db.prepare(`INSERT INTO recovery_enrollments(network,root,revision,service,proof,nonce,link,signature,discordId,sessionId)
      VALUES (?,?,?,?,'unused','fresh-nonce',?,'unused',?,'fresh')`).run(
      Uint8Array.from(input.proof.pin.network).toHex(), Uint8Array.from(links.other.request.guest.proof.root).toHex(),
      other.enrollment.revision, service, other.enrollment.link, user.discordId);
    return other;
  }
  function founderBrowser() {
    const who = ownerLogin();
    return body => accountRecovery(post("/account/recovery", body, { Origin: origin }), env, ctx, who);
  }
  async function register(request, byGuest = false) {
    return send("/native/invite", { ...await credentials(byGuest ? browser(false) : founderBrowser()), request });
  }
  async function invited(n) {
    const invite = Buffer.alloc(32, n).toString("base64url");
    const digest = createHash("sha256").update(invite).digest("hex");
    return { ...await credentials(browser(false), { network, digest, discordId: user.discordId }), invite };
  }
  const advance = directory => open().advance({ network, account }, { pin: input.proof.pin, directory });
  return { db, env, ctx, storage, guest, browser, login, locate, admit, send, confirm: value => { confirm = value; },
    invited, register, advance, enrollOther, founderBrowser, guestStorage };
}

test("the founder enrolls a service, adds a sibling explicitly and retires just that installation", async t => {
  const { db, env, founderBrowser, browser, locate, invited, register, admit, send, storage, guestStorage, advance } =
    await admissionFlow(t, { fresh: true });
  const { link, issue, sibling } = links.host;
  const { network, account } = sibling;
  const founder = link.account;
  const discordId = "123456789012345678";
  const select = async (service_account, wrongOwner = false) => ({
    ...await credentials(wrongOwner ? browser(false) : founderBrowser(), undefined,
      { network, service_account, discordId: wrongOwner ? "123456789012345679" : discordId }),
    service_account,
  });
  const invite = Buffer.alloc(32, 4).toString("base64url");
  const digest = createHash("sha256").update(invite).digest("hex");
  const join = async () => ({ ...await credentials(founderBrowser(), { network, digest, discordId }), invite });
  const signup = { ...await select("new"), signup: true };
  assert.equal((await locate({ ...await select("new", true), signup: true })).status, 403);
  assert.equal((await locate({ ...signup, service_account: undefined })).status, 403);
  const offer = await (await locate(signup)).json();
  assert.deepEqual(offer.admission, { network_pin: input.proof.pin });
  const { enrollment, service_owner } = certify(issue);
  assert.equal(service_owner, wasm(input).enrollment.link);
  const root = Uint8Array.from(issue.request.guest.proof.root).toHex();
  const nonce = offer.challenge.nonce;
  const request = { network: Uint8Array.from(input.proof.pin.network).toHex(), root,
    revision: enrollment.revision, service: input.service, nonce, link: enrollment.link };
  const signing = await crypto.subtle.importKey("pkcs8",
    Uint8Array.fromHex("302e020100300506032b657004220420" + "04".repeat(32)), "Ed25519", false, ["sign"]);
  request.signature = Buffer.from(await crypto.subtle.sign("Ed25519", signing, Buffer.concat([
    Buffer.from("lalia/recovery/enroll\0"), Buffer.from(Object.values(request).join(""), "hex"),
  ]))).toString("hex");
  const receipt = await send("/native/enroll", { ...signup, signup: undefined, request });
  assert.equal((await receipt.json()).link, enrollment.link);
  assert.ok((await register(link)).ok);
  assert.equal((await locate(await invited(4))).status, 403);
  assert.equal((await admit(await invited(4), issue.request)).status, 403);
  assert.equal((await locate(await join())).status, 200);
  assert.equal((await admit(await join(), issue.request)).status, 200);
  assert.equal((await admit(await join(), issue.request)).status, 200);
  assert.equal((await (await locate(await credentials(founderBrowser()))).json()).account, founder);
  assert.equal((await locate(await select(founder))).status, 403);
  assert.equal((await locate(await select(account, true))).status, 403);
  const selected = await select(account);
  assert.equal((await locate({ ...selected, service_account: founder })).status, 403);
  assert.equal((await (await locate(selected)).json()).account, account);
  const install = code => send("/native/device", { ...code, request: sibling });
  assert.equal((await install(await credentials(founderBrowser()))).status, 403);
  assert.equal((await install(await select(account, true))).status, 403);
  assert.equal((await install(selected)).status, 200);
  const routes = await (await founderBrowser()({ kind: "linked_accounts", after: "" })).json();
  assert.deepEqual(routes.accounts.map(row => row.account).sort(), [account, founder].sort());
  const review = async () => (await founderBrowser()({ kind: "devices", network, account })).json();
  const devices = await review();
  assert.deepEqual(devices.capabilities, ["blind_custody"]);
  assert.equal(devices.placement, undefined);
  assert.equal(devices.devices.length, 2);
  const added = devices.devices.find(item => !item.signup);
  const original = devices.devices.find(item => item.signup);
  const scope = { network, account: founder };
  const choices = async () => (await founderBrowser()({ kind: "devices", ...scope })).json();
  const before = await choices();
  assert.deepEqual(before.placement, { conflict: false, choices: [
    { device: original.device, endpoint: original.endpoint, selected: false },
  ] });
  const placement = (tip, devices) => ({ kind: "placement", ...scope, request: { ...scope, tip, devices } });
  const set = placement(before.tip, [original.device]);
  assert.equal((await browser(false)(set)).status, 403);
  for (const ids of [[added.device], [before.devices[0].device], [original.device, original.device]]) {
    assert.ok(!(await founderBrowser()(placement(before.tip, ids))).ok);
  }
  const interrupted = founderBrowser();
  storage.failCommit = true;
  await assert.rejects(interrupted(set), /commit failed/);
  storage.failCommit = false;
  assert.equal((await choices()).tip, before.tip);
  assert.ok(!(await interrupted(set)).ok);
  const { tip: placed } = await (await founderBrowser()(set)).json();
  const selectedView = await choices();
  assert.equal(selectedView.tip, placed);
  assert.equal(selectedView.placement.choices[0].selected, true);
  assert.ok(!(await founderBrowser()(placement(before.tip, []))).ok);
  const directory = async creds => (await (await locate(creds)).json()).confirmed_directory;
  const verified = await directory(await credentials(founderBrowser()));
  assert.ok(certify({ kind: "catch_up", ...scope }, { ...input, proof: { ...input.proof, directory: verified } }));
  // The founder can choose the sibling only once its signed addition
  // reaches the founder directory. Both previously confirmed tips survive.
  const siblingView = await directory(await select(account));
  const merge = sibling => advance({ ...verified, changes: [...verified.changes, ...sibling.changes] });
  assert.ok(await merge(siblingView));
  const both = await choices();
  assert.equal(both.placement.choices.length, 2);
  assert.equal(both.placement.choices.find(c => c.device === added.device).selected, false);
  assert.ok((await founderBrowser()(placement(both.tip, [added.device]))).ok);
  const relay = await relayRoute(db, input.service, added.endpoint);
  const host = new RecoveryAuthority({ storage: guestStorage, db, service: env.RECOVERY_SERVICE,
    privateKey: await signer(), certify: wasm });
  assert.equal(host.relayAllowed(relay), true);
  assert.ok((await founderBrowser()({ kind: "revoke_device", network, account,
    request: removal(devices, added.device) })).ok);
  assert.equal(host.relayAllowed(relay), false);
  assert.deepEqual((await review()).devices.map(item => item.signup), [true]);
  const current = await directory(await credentials(founderBrowser()));
  const retired = await directory(await select(account));
  assert.ok(await advance({ ...current, changes: [...current.changes, ...retired.changes] }));
  const after = await choices();
  assert.deepEqual(after.placement, before.placement);
  assert.ok(!(await founderBrowser()(placement(after.tip, [added.device]))).ok);
  assert.ok((await founderBrowser()(placement(after.tip, []))).ok);
});

test("a link binds native consent and spends only with its committed admission", async t => {
  const { db, storage, login, invited, register, locate, admit, confirm, enrollOther } = await admissionFlow(t);
  const { invite, first, other } = links;
  const token = Buffer.alloc(32, 1).toString("base64url");
  const digest = createHash("sha256").update(token).digest("hex");
  const saved = () => storage.sql.exec("SELECT * FROM recovery_invitations").toArray()[0];
  assert.equal((await register(invite, true)).status, 403);
  assert.equal((await register({ ...invite, delegation: "ab" })).status, 403);
  assert.equal(saved(), undefined);
  for (let i = 0; i < 2; i++) {
    assert.deepEqual(await (await register(invite)).json(), { digest, expires: invite.invitation.expires });
  }
  assert.ok(!JSON.stringify(saved()).includes(token));
  assert.equal((await locate({ ...await login(), invite: token })).status, 403);
  const code = await invited(1);
  assert.equal((await locate({ ...code, invite: token.slice(0, -1) + "B" })).status, 400);
  assert.equal((await locate({ ...code, invite: (await invited(2)).invite })).status, 403);
  assert.equal((await locate({ ...code, invite: undefined })).status, 403);
  const offer = await (await locate(code)).json();
  assert.equal(offer.admission.predicate, saved().predicate);
  assert.equal(offer.admission.tip, first.request.tip);
  assert.ok(saved().grant);
  assert.equal((await admit(code, admission.request)).status, 403);
  storage.failCommit = true;
  await assert.rejects(admit(await invited(1), first.request), /commit failed/);
  storage.failCommit = false;
  assert.ok(saved().grant);
  confirm(false);
  assert.equal((await admit(await invited(1), first.request)).status, 503);
  assert.equal(saved().grant, null);
  assert.equal((await register(invite)).status, 403);
  assert.equal((await locate(await invited(1))).status, 403);
  confirm(true);
  enrollOther();
  assert.equal((await admit(await invited(1), other.request)).status, 403);
  storage.sql.exec("UPDATE recovery_invitations SET expires = 1");
  const installed = await (await admit(await invited(1), first.request)).json();
  const proof = { pin: installed.network_pin, directory: installed.confirmed_directory };
  assert.equal(proof.directory.changes.length, 1);
  assert.equal(certify({ kind: "admit", phase: "resume", request: first.request },
    { ...input, proof, saved: [proof.directory.changes[0].id] }).account, installed.account);
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='admit'").get().n, 2);
});

test("two concurrent claims of one invitation can publish only one membership", async t => {
  const { invited, register, admit, storage, enrollOther } = await admissionFlow(t);
  enrollOther();
  assert.ok((await register(links.invite)).ok);
  const codes = await Promise.all([invited(1), invited(1)]);
  const result = await Promise.all([admit(codes[0], links.first.request), admit(codes[1], links.other.request)]);
  assert.deepEqual(result.map(r => r.status).sort(), [200, 403]);
  assert.equal(storage.sql.exec("SELECT grant FROM recovery_invitations").toArray()[0].grant, null);
  const loser = result[0].ok ? links.other : links.first;
  assert.equal((await admit(await invited(1), loser.request)).status, 403);
});

test("a founder removal vetoes the stale linked relay grant only after it commits", async t => {
  const { db, env, ctx, storage, guestStorage, advance, register, invited, admit, confirm } = await admissionFlow(t);
  assert.ok((await register(links.invite)).ok);
  const installed = await (await admit(await invited(1), links.first.request)).json();
  const { account } = installed;
  const network = links.first.request.network;
  const endpoint = Uint8Array.from(links.first.request.guest.proof.devices[0].endpoint).toHex();
  const token = "12".repeat(32);
  env.RELAY_TOKEN_SHA256 = createHash("sha256").update(token).digest("hex");
  const check = async (key, status, context = ctx) => {
    const reply = await relayAccess(new Request(`${env.PUBLIC_ORIGIN}/relay-auth`, {
      method: "POST", headers: { Authorization: `Bearer ${token}`, "X-Iroh-Endpoint-Id": key },
    }), env, context);
    assert.equal(reply.status, status);
    assert.equal(reply.headers.get("X-Lalia-Endpoint"), status === 503 ? null : key);
    assert.equal(await reply.json(), status === 200);
  };
  const route = await relayRoute(db, input.service, endpoint);
  assert.equal(route.account, account);
  await check(endpoint, 200);
  const founder = Uint8Array.from(input.proof.directory.initial.devices[0].endpoint).toHex();
  const current = await relayRoute(db, input.service, founder);
  assert.equal(current.network, network);
  // The founder signed this removal on an independent admission path.
  // Preserve the service's already committed path at the merge.
  const cut = { ...links.cut, changes: [...links.cut.changes, ...installed.confirmed_directory.changes] };
  certify({ kind: "observe", network, account: current.account },
    { ...input, proof: { pin: input.proof.pin, directory: cut } });
  storage.failCommit = true;
  await assert.rejects(advance(cut), /commit failed/);
  storage.failCommit = false;
  assert.deepEqual((await relayRoute(db, input.service, endpoint)).observers, [current.account]);
  await check(endpoint, 200);
  const offline = { exports: { Recovery: { getByName(name) {
    if (name.endsWith(`:${current.account}`)) throw new Error("observer offline");
    return ctx.exports.Recovery.getByName(name);
  } } } };
  await check(endpoint, 503, offline);
  assert.ok(await advance(cut));
  const stale = new RecoveryAuthority({ storage: guestStorage, db, service: input.service,
    privateKey: await signer(), certify: wasm });
  assert.equal(stale.relayAllowed(route), true);
  await check(endpoint, 403);
  confirm(false);
  await check(endpoint, 403);
  await check(founder, 200);
});

test("a member invitation checks the founder view and cannot bypass an observed removal", async t => {
  const { advance, register, invited, locate, admit, enrollOther } = await admissionFlow(t);
  assert.equal((await register(links.member, true)).status, 403);
  assert.ok(await advance(links.joined));
  assert.equal((await register(links.member)).status, 403);
  assert.ok((await register(links.member, true)).ok);
  const code = await invited(3);
  assert.equal((await (await locate(code)).json()).admission.account, links.member.account);
  enrollOther();
  assert.equal((await admit(code, links.from_member.request)).status, 403);
  assert.ok(await advance(links.cut));
  assert.equal((await locate(await invited(3))).status, 403);
});

test("only the predecessor's Discord owner may accept an exact founder readmission", async t => {
  const { db, guest, advance, register, invited, admit, enrollOther, locate, login } = await admissionFlow(t);
  assert.equal((await register(links.readmit)).status, 403);
  db.prepare("INSERT INTO native_directory(link, genesis, account) VALUES (?, ?, ?)")
    .run(guest.enrollment.link, admission.request.network, guest.account);
  const signup = async () => locate({ ...await login(false), signup: true });
  assert.ok(await advance(links.joined));
  assert.equal((await signup()).status, 403);
  assert.ok(await advance(links.cut));
  const returned = await (await signup()).json();
  assert.deepEqual(Object.keys(returned).sort(), ["admission", "challenge"]);
  assert.deepEqual(returned.admission, { network_pin: input.proof.pin });
  assert.equal(returned.challenge.service, input.service);
  const operation = { kind: "return_signup", request: { network: admission.request.network, account: guest.account } };
  const cut = { ...input, proof: { pin: input.proof.pin, directory: links.cut } };
  assert.equal(certify(operation, { ...cut, saved: [] }), null);
  assert.deepEqual(certify(operation, { ...cut, saved: [links.cut.changes.find(c => c.action.Remove).id] }),
    { removed: true });
  const other = enrollOther();
  assert.ok((await register(links.readmit)).ok);
  const previous = db.prepare("SELECT discordId FROM recovery_enrollments WHERE sessionId = 'other'").get();
  const set = db.prepare("UPDATE recovery_enrollments SET discordId = ? WHERE sessionId = 'other'");
  set.run("123456789012345678");
  assert.equal((await signup()).status, 403);
  assert.equal((await admit(await invited(2), links.fresh.request)).status, 403);
  set.run(previous.discordId);
  const result = await (await admit(await invited(2), links.fresh.request)).json();
  assert.equal(result.account, other.account);
  const endpoint = Uint8Array.from(links.fresh.request.guest.proof.devices[0].endpoint).toHex();
  const route = await relayRoute(db, input.service, endpoint);
  assert.equal(route.account, other.account);
  assert.equal(route.observers, undefined);
  assert.equal(result.confirmed_directory.changes.length, 3);
  const proof = { pin: result.network_pin, directory: result.confirmed_directory };
  const catchUp = account => certify({ kind: "catch_up", network: admission.request.network, account }, { ...input, proof });
  assert.equal(catchUp(links.member.account), null);
  assert.equal(catchUp(other.account).read_directory, true);
  assert.deepEqual(await (await locate(await login(false))).json(), result);
  assert.equal((await signup()).status, 403);
});

test("native admission requires the configured role, persists both views and survives a lost reply", async t => {
  const { db, env, storage, guest, login, locate, admit, confirm } = await admissionFlow(t);
  const before = () => storage.sql.exec("SELECT tip FROM recovery_views").toArray()[0].tip;
  const denied = await login(false);
  assert.equal((await locate(denied)).status, 403);
  assert.equal((await admit(denied)).status, 403);
  const code = await login();
  const offer = await (await locate(code)).json();
  const { network, account, tip } = admission.request;
  assert.deepEqual(offer, { admission: {
    network_pin: input.proof.pin, account, tip, predicate: Uint8Array.from(admission.request.guest.predicate).toHex(),
  } });
  assert.equal((await locate(code)).status, 403);
  assert.equal((await admit(code, undefined, { Origin: env.PUBLIC_ORIGIN })).status, 400);
  assert.equal((await admit(code, { ...admission.request, account: guest.account })).status, 400);
  assert.equal((await admit(code, { ...admission.request, login: "client" })).status, 400);
  assert.equal(before(), tip);
  confirm(false);
  assert.equal((await admit(code)).status, 503);
  assert.notEqual(before(), tip);
  const committed = before();
  assert.equal((await admit(code)).status, 403);
  assert.equal((await locate({ ...await login(), refresh: admission.request })).status, 403);
  confirm(true);
  const altered = structuredClone(admission.request);
  altered.guest.attempt[0] ^= 1;
  assert.equal((await admit(await login(), altered)).status, 403);
  const result = await admit(await login(false));
  assert.equal(result.status, 200);
  const installed = await result.json();
  assert.equal(installed.account, guest.account);
  assert.equal(installed.confirmed_directory.changes.length, 1);
  const proof = { pin: installed.network_pin, directory: installed.confirmed_directory };
  assert.equal(certify({ kind: "catch_up", account: guest.account, network }, { ...input, proof }).read_directory, true);
  assert.deepEqual(await (await locate(await login(false))).json(), installed);
  assert.equal(before(), committed);
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='admit'").get().n, 1);
});

test("guest verification continues across batches with one admission and one login", async t => {
  let batches = 0;
  const { login, admit, guest, db } = await admissionFlow(t, {
    guestVerifier(context, checks) {
      if (context.operation.kind === "observe" && ++batches < 3) throw new MoreRecoveryChecks();
      return wasm(context, checks);
    },
  });
  const result = await admit(await login());
  assert.equal(result.status, 200);
  const installed = await result.json();
  assert.equal(batches, 3);
  assert.equal(installed.account, guest.account);
  assert.equal(installed.confirmed_directory.changes.length, 1);
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='admit'").get().n, 1);
});

test("an interrupted founder commit spends the login, not the saved admission", async t => {
  const { db, storage, login, admit } = await admissionFlow(t);
  const first = await login();
  storage.failCommit = true;
  await assert.rejects(admit(first), /commit failed/);
  storage.failCommit = false;
  const claims = () => db.prepare("SELECT binding FROM recovery_logins WHERE kind='admit'").all();
  assert.equal(claims().length, 1);
  assert.equal(storage.sql.exec("SELECT tip FROM recovery_views").toArray()[0].tip, admission.request.tip);
  assert.equal((await admit(first)).status, 403);
  assert.equal((await admit(await login(false))).status, 403);
  const [a, b] = await Promise.all([login(), login()]);
  const results = await Promise.all([admit(a), admit(b)]);
  assert.equal(results.filter(r => r.ok).length, 1);
  assert.equal(claims().length, 2);
  assert.equal(claims()[0].binding, claims()[1].binding);
});

test("a different Discord identity or changed deployment cannot obtain an admission", async t => {
  const { db, env, storage, login, admit } = await admissionFlow(t);
  env.DISCORD_ROLE_ID = "333";
  assert.equal((await admit(await login())).status, 403);
  env.DISCORD_ROLE_ID = "222";
  db.prepare("UPDATE recovery_enrollments SET discordId = ? WHERE sessionId = 'other'").run("123456789012345678");
  assert.equal((await admit(await login())).status, 403);
  assert.equal(storage.sql.exec("SELECT tip FROM recovery_views").toArray()[0].tip, admission.request.tip);
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='admit'").get().n, 0);
});

test("the native lookup rechecks the confirmed view and returns only signed directory inputs", async t => {
  const { browser, locate, redeem, request, origin, calls } = await routed(t);
  const body = await credentials(browser);
  assert.equal((await locate(body, { Origin: origin })).status, 400);
  assert.equal((await locate({ ...body, account: request.account })).status, 400);
  assert.equal((await locate({ ...body, code_verifier: "a".repeat(43) })).status, 403);
  assert.equal(calls(), 0);
  const response = await locate(body);
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("Cache-Control"), "no-store");
  assert.deepEqual(await response.json(), {
    network_pin: input.proof.pin, account: request.account, confirmed_directory: input.proof.directory,
  });
  assert.equal((await locate(body)).status, 403);
  assert.equal((await redeem({ ...body, request })).status, 200);
  assert.equal(calls(), 2);
});

test("a stale lookup index cannot authorize a read", async t => {
  const { browser, locate, storage, calls } = await routed(t);
  const body = await credentials(browser);
  storage.sql.exec("DELETE FROM recovery_confirmed");
  assert.equal((await locate(body)).status, 403);
  assert.equal(calls(), 1);
});

test("only native PKCE redemption can dispatch the app request to its confirmed authority", async t => {
  const { browser, redeem, request, origin, owner, calls } = await routed(t);
  assert.equal((await browser({ kind: "sign_in", ...request })).status, 400);
  const body = { ...await credentials(browser), request };
  const exchange = (headers, extra) => redeem({ ...body, ...extra }, headers);
  for (const headers of [{ Origin: origin }, { Cookie: "session=other" }, { Authorization: "Bearer other" }]) {
    assert.equal((await exchange(headers)).status, 400);
  }
  assert.equal((await exchange({}, { login: owner })).status, 400);
  assert.equal((await exchange({}, { code_verifier: "a".repeat(43) })).status, 403);
  assert.equal(calls(), 0);
  const response = await exchange();
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("Cache-Control"), "no-store");
  const result = await response.json();
  assert.deepEqual(Object.keys(result), ["receipt"]);
  assert.match(result.receipt, /^[a-f0-9]+$/);
  assert.equal((await exchange()).status, 403);
  assert.equal(calls(), 1);
});

// Opt-in Linux installer test. Only the browser and HTTPS boundary are
// simulated; the loopback callback, Worker handlers and Wasm are real.
const trial = process.env.LALIA_NATIVE_TRIAL;
if (trial) test("Linux installer enrolls a headless service and adds only its selected sibling", async t => {
  const { founderBrowser, send, db, locate } = await admissionFlow(t, { fresh: true });
  const network = admission.request.network, discordId = "123456789012345678";
  const [host, replica, founder, codeFile, proof, link] = ["host", "replica", "founder", "code", "proof", "link"]
    .map(name => join(dirname(trial), name));
  const caps = "blind_custody,public_read,search_helper";
  const ssh = "operator@home.example.org";
  const env = { ...process.env, LALIA_SIGN_IN: "", LALIA_RECOVERY_ORIGIN: "https://auth.wilk.dev",
    LALIA_RECOVERY_SERVICE: input.service };
  const run = args => {
    const child = spawn("dart", ["tool/sign_in_check.dart", ...args], {
      cwd: new URL("../../app/", import.meta.url), stdio: ["pipe", "pipe", "inherit"], env,
    });
    const closed = once(child, "close");
    t.after(async () => {
      if (child.exitCode === null && child.signalCode === null) child.kill();
      await closed;
    });
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
    return {
      async next() {
        const { done, value } = await lines.next();
        if (done) {
          const [code, signal] = await closed;
          assert.fail(`${args[0]} stopped before the next installer reply (${signal ?? code})`);
        }
        return JSON.parse(value);
      },
      reply(text) { child.stdin.write(text + "\n"); },
      async finish(failed = false) {
        child.stdin.end();
        assert.equal((await closed)[0], failed ? 1 : 0, args[0]);
        assert.equal((await lines.next()).done, true);
      },
    };
  };
  await run(["code", codeFile]).finish();
  const recovery = readFileSync(codeFile, "utf8").trim();
  assert.equal(statSync(codeFile).mode & 0o777, 0o600);
  let revision, first, invite;
  for (const phase of ["register", "renew", "invite", "join", "retry", "install", "resume"]) {
    const enrolling = phase === "register" || phase === "renew";
    const adding = phase === "install" || phase === "resume";
    const issuing = phase === "invite";
    const args = enrolling ? ["register", ssh, host, caps, codeFile, proof]
      : issuing ? ["invite", founder, caps, revision, proof, link]
      : adding ? ["install", ssh, replica, revision] : ["join", ssh, host, caps, link];
    if (issuing) {
      await run(["invite", founder, "blind_custody", revision, proof, link]).finish(true);
      await run(["invite", founder, caps, "ab".repeat(32), proof, link]).finish(true);
    }
    const app = run(args);
    const command = !issuing && await app.next();
    const page = new URL(await app.next());
    const { redirect_uri, state, code_challenge, code_challenge_method, invitation, service_account } =
      Object.fromEntries(new URLSearchParams(page.hash.slice(1)));
    const socket = new URL(redirect_uri);
    if (!issuing) assert.equal(command,
      `On your computer run ssh -N -o ExitOnForwardFailure=yes -L ${socket.host}:${socket.host} ${ssh}, then open`);
    assert.equal(page.origin + page.pathname, env.LALIA_RECOVERY_ORIGIN + "/account/native");
    assert.equal(service_account, enrolling ? "new" : adding ? revision : undefined);
    assert.equal(invitation, !enrolling && !adding && !issuing ? createHash("sha256").update(invite).digest("hex") : undefined);
    assert.ok(!page.href.includes(recovery) && (!invite || !page.href.includes(invite)));
    const auth = await founderBrowser()({ kind: "native_code", redirect_uri, code_challenge, code_challenge_method,
      service: service_account && { network, service_account, discordId },
      invitation: invitation && { network, digest: invitation, discordId } });
    assert.equal(auth.status, 200);
    const { code } = await auth.json();
    // Two loopback namespaces in production. Here a second local socket
    // forwards the unmodified HTTP request, including the original Host.
    const forward = createServer(client => {
      const target = connect(Number(socket.port), socket.hostname);
      client.pipe(target).pipe(client);
    });
    forward.listen(0, "127.0.0.1");
    await once(forward, "listening");
    try {
      const request = get({ host: "127.0.0.1", port: forward.address().port, headers: { Host: socket.host },
        path: `/lalia?${new URLSearchParams({ code, state, iss: page.origin })}`, agent: false });
      const [reply] = await once(request, "response");
      assert.equal(reply.statusCode, 200);
      reply.resume();
      await once(reply, "end");
    } finally {
      forward.close();
    }
    const lost = ["register", "join", "install"].includes(phase);
    for (const operation of [
      ...issuing || phase === "retry" ? [] : ["directory"],
      ...phase === "resume" ? [] : [issuing ? "invite" : enrolling ? "enroll" : adding ? "device" : "admit"],
    ]) {
      const [path, body] = await app.next();
      assert.equal(path, `/native/${operation}`);
      assert.equal(body.service_account, service_account);
      assert.equal(body.invite, invitation ? invite : undefined);
      assert.equal(body.code, code);
      assert.ok(!JSON.stringify(body).includes(recovery) && !page.href.includes(body.code_verifier));
      if (phase === "join" && operation === "admit") first = body.request;
      if (phase === "retry") assert.deepEqual(body.request, first);
      if (operation === "device") assert.equal(body.request.account, revision);
      const response = await send(path, body);
      assert.equal(response.status, 200, `${phase} ${path}`);
      const text = await response.text();
      if (operation === "directory" && phase === "install") {
        const step = join(dirname(trial), "step"), location = join(dirname(trial), "location");
        writeFileSync(step, JSON.stringify({ prepare: "127.0.0.1:12345" }));
        writeFileSync(location, text);
        for (const selection of [[], ["ab".repeat(32)]]) {
          const result = spawnSync(env.LALIA_PEER, [replica, "network", "sign-in", input.service,
            step, location, ...selection], { env, encoding: "utf8" });
          assert.match(result.stderr, /wrong account type or service revision/);
          assert.ok(!existsSync(replica));
        }
      }
      app.reply(lost && operation !== "directory" ? "" : text);
    }
    if (phase === "renew") {
      const line = await app.next();
      assert.match(line, /^Service account: [a-f0-9]{64}$/);
      revision = line.split(" ").at(-1);
      assert.deepEqual(Object.keys(JSON.parse(readFileSync(proof))).sort(), ["devices", "record", "root"]);
    }
    await app.finish(lost);
    if (phase === "register") {
      for (const flags of [[], ["--service-account", "blind_custody"]]) {
        assert.equal(spawnSync(env.LALIA_PEER, [host, "network", "enrollment-state", ...flags], { env }).status, 1);
      }
    }
    if (issuing) {
      assert.equal(statSync(link).mode & 0o777, 0o600);
      invite = new URL(readFileSync(link, "utf8").trim()).hash.slice(1);
    }
  }
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='admit'").get().n, 1);
  const devices = await founderBrowser()({ kind: "devices", network, account: revision });
  const review = await devices.json();
  assert.equal(review.devices.length, 2);
  assert.equal(review.capabilities.join(","), caps);
  const scope = { network, account: admission.request.account };
  const { tip } = await (await founderBrowser()({ kind: "devices", ...scope })).json();
  const request = { ...scope, tip, devices: [review.devices.find(d => d.signup).device] };
  assert.ok((await founderBrowser()({ kind: "placement", ...scope, request })).ok);
  const placed = await (await locate(await credentials(founderBrowser()))).json();
  writeFileSync(trial + "-placement.json", JSON.stringify(placed.confirmed_directory));
});

if (trial) for (const invited of [false, true]) test(invited
  ? "Linux installer redeems a link without the role and creates a second link"
  : "Linux installer registers, joins and retries a lost admission without the role", async t => {
  const { browser, send, db, register } = await admissionFlow(t, { fresh: true });
  const token = Buffer.alloc(32, 1).toString("base64url");
  const digest = createHash("sha256").update(token).digest("hex");
  if (invited) assert.ok((await register(links.invite)).ok);
  const app = spawn("dart", ["tool/sign_in_check.dart"], {
    cwd: new URL("../../app/", import.meta.url), stdio: ["pipe", "pipe", "inherit"],
    env: { ...process.env, LALIA_NATIVE_TRIAL: trial + (invited ? "-invited" : "-guest"), LALIA_REGISTER_TRIAL: "1",
      LALIA_INVITE_TRIAL: invited ? "1" : "0",
      LALIA_SIGN_IN: "", LALIA_RECOVERY_ORIGIN: "https://auth.wilk.dev", LALIA_RECOVERY_SERVICE: input.service },
  });
  const closed = once(app, "close");
  t.after(async () => {
    if (app.exitCode === null && app.signalCode === null) app.kill();
    await closed;
  });
  const lines = createInterface({ input: app.stdout })[Symbol.asyncIterator]();
  const next = async () => JSON.parse((await lines.next()).value);
  if (invited) app.stdin.write(`https://auth.wilk.dev/invite#${token}\n`);
  let original, signup, installed;
  for (const phase of ["register", "renew", "join", "retry", ...invited ? ["invite"] : []]) {
    const enrolling = phase === "register" || phase === "renew";
    const url = new URL(await next());
    assert.equal(url.origin + url.pathname, "https://auth.wilk.dev/account/native");
    const { redirect_uri, state, code_challenge, code_challenge_method, invitation } =
      Object.fromEntries(new URLSearchParams(url.hash.slice(1)));
    assert.match(redirect_uri, /^http:\/\/127\.0\.0\.1:\d+\/lalia$/);
    assert.ok(!url.href.includes(token));
    const using = invited && phase !== "invite";
    assert.equal(invitation, using ? digest : undefined);
    const auth = await browser(!invited && phase !== "retry")({
      kind: "native_code", redirect_uri, code_challenge, code_challenge_method,
      invitation: using ? { digest, network: admission.request.network, discordId: "123456789012345679" } : undefined,
    });
    const { code } = await auth.json();
    const returned = await fetch(`${redirect_uri}?${new URLSearchParams({ code, state, iss: url.origin })}`,
      { redirect: "error" });
    assert.equal(returned.status, 200);
    await returned.text();
    if (phase === "invite") {
      const [path, body] = await next();
      assert.equal(path, "/native/invite");
      assert.equal(body.request.account, installed.account);
      assert.equal(body.invite, undefined);
      const result = await send(path, body);
      assert.equal(result.status, 200);
      const receipt = await result.json();
      app.stdin.write(JSON.stringify(receipt) + "\n");
      const [address, revision] = await next();
      assert.equal(revision, installed.account);
      assert.match(address, /^https:\/\/auth\.wilk\.dev\/invite#[\w-]{43}$/);
      const secret = new URL(address).hash.slice(1);
      assert.equal(createHash("sha256").update(secret).digest("hex"), receipt.digest);
      assert.ok(!JSON.stringify(body).includes(secret));
      continue;
    }
    if (phase !== "retry") {
      const [path, lookup] = await next();
      assert.equal(path, "/native/directory");
      assert.equal(lookup.signup, enrolling ? true : undefined);
      assert.equal(lookup.invite, using ? token : undefined);
      const result = await send(path, lookup);
      assert.equal(result.status, 200);
      app.stdin.write(await result.text() + "\n");
    }
    const [path, body] = await next();
    assert.equal(path, enrolling ? "/native/enroll" : "/native/admit");
    assert.equal(body.code, code);
    assert.equal(body.invite, using ? token : undefined);
    if (phase === "join") original = body.request;
    if (phase === "retry") assert.deepEqual(body.request, original);
    const result = await send(path, body);
    assert.equal(result.status, 200);
    assert.equal((await send(path, body)).status, 403);
    const text = await result.text();
    if (phase === "register") signup = JSON.parse(text);
    if (phase === "renew") assert.deepEqual(JSON.parse(text), signup);
    if (phase === "retry") installed = JSON.parse(text);
    app.stdin.write((phase === "register" || phase === "join" ? "" : text) + "\n");
  }
  app.stdin.end();
  assert.equal((await lines.next()).done, true);
  assert.equal((await closed)[0], 0);
  assert.equal(db.prepare("SELECT count(*) AS n FROM recovery_logins WHERE kind='admit'").get().n, 1);
});

if (trial) for (const lost of [false, true]) test(lost
  ? "Linux installer recovers the committed device after a lost reply without a second grant"
  : "Linux installer receives the app's single routed receipt", async t => {
  const { browser, locate, redeem, origin, calls, request, login } = await routed(t);
  const app = spawn("dart", ["tool/sign_in_check.dart"], {
    cwd: new URL("../../app/", import.meta.url), stdio: ["pipe", "pipe", "inherit"],
    env: {
      ...process.env, LALIA_SIGN_IN: "", LALIA_RECOVERY_ORIGIN: origin, LALIA_RECOVERY_SERVICE: input.service,
      LALIA_NATIVE_TRIAL: lost ? trial + "-lost" : trial, LALIA_LOST_DEVICE: lost ? "1" : "0",
    },
  });
  const closed = once(app, "close");
  t.after(async () => {
    if (app.exitCode === null && app.signalCode === null) app.kill();
    await closed;
  });
  const lines = createInterface({ input: app.stdout })[Symbol.asyncIterator]();
  const next = async () => JSON.parse((await lines.next()).value);
  let receipt;
  for (const who of lost ? [undefined, login()] : [undefined]) {
    const url = new URL(await next());
    assert.equal(url.origin + url.pathname, origin + "/account/native");
    const { redirect_uri, state, code_challenge, code_challenge_method } =
      Object.fromEntries(new URLSearchParams(url.hash.slice(1)));
    assert.match(redirect_uri, /^http:\/\/127\.0\.0\.1:\d+\/lalia$/);
    const auth = await browser({ kind: "native_code", redirect_uri, code_challenge, code_challenge_method }, who);
    assert.equal(auth.status, 200);
    const { code } = await auth.json();
    const returned = await fetch(`${redirect_uri}?${new URLSearchParams({ code, state, iss: origin })}`,
      { redirect: "error" });
    assert.equal(returned.status, 200);
    await returned.text();
    const lookup = await next();
    const directory = await locate(lookup);
    assert.equal(directory.status, 200);
    const text = await directory.text();
    app.stdin.write(text + "\n");
    if (who) {
      const { changes } = JSON.parse(text).confirmed_directory;
      assert.equal(changes.length, 1);
      assert.equal(Uint8Array.from(changes[0].wire).toHex(), receipt);
      break;
    }
    const body = await next();
    assert.deepEqual(body, { ...lookup, request: body.request });
    for (const field of ["network", "account", "tip"]) assert.equal(body.request[field], request[field]);
    const result = await redeem(body);
    assert.equal(result.status, 200);
    const reply = await result.text();
    receipt = JSON.parse(reply).receipt;
    app.stdin.write((lost ? "" : reply) + "\n");
  }
  app.stdin.end();
  assert.equal((await lines.next()).done, true);
  assert.equal((await closed)[0], 0);
  assert.equal(calls(), lost ? 3 : 2);
});
