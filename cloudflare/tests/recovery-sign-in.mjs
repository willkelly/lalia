// Synthetic inputs from roster::signin::tests::service::sign_in_fixture.
// Never use the fixed test key in a coordinator.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createInterface } from "node:readline";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { RecoveryAuthority } from "../recovery-authority.mjs";
import { RecoveryObject } from "../recovery-object.mjs";
import { accountRecovery, nativeDevice } from "../recovery-router.mjs";
import { recoveryVerifier } from "../recovery-wasm.mjs";
import { recoveryMigrations } from "./migrations.mjs";
import { recoveryStorage } from "./recovery-storage.mjs";

const { LALIA_SIGN_IN, LALIA_RECOVERY_AUTHORITY, LALIA_RECOVERY_WASM } = process.env;
const { input, expected } = JSON.parse(readFileSync(LALIA_SIGN_IN));
const wasm = recoveryVerifier(new WebAssembly.Module(readFileSync(LALIA_RECOVERY_WASM)));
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
  assert.equal(certify(check).checked, true);
  assert.equal(certify({ ...check, expires: check.expires - 1 }), null);
  assert.equal(certify({ ...check, receipt: receipt.slice(0, -2) }), null);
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

test("one confirmed native login releases just one independently verifiable receipt", async t => {
  const { db, request, login, owner, open } = await setup(t);
  const operations = [];
  const authority = open((input, checks) => {
    if (input.operation.kind === "sign_in") operations.push(input.operation);
    return wasm(input, checks);
  });
  for (const change of [{ message: expected }, { tip: "00".repeat(32) }, { device: {} }]) {
    assert.equal(await authority.signInDevice({ ...request, ...change }, owner), null);
  }
  operations.length = 0;
  const results = await Promise.all([request, { ...request, attempt: "42".repeat(32) }]
    .map(packet => authority.signInDevice(packet, owner)));
  assert.equal(results.filter(Boolean).length, 1);
  const index = results.findIndex(Boolean);
  const result = results[index];
  assert.deepEqual(Object.keys(result), ["receipt"]);
  const operation = operations[index];
  const deadline = db.prepare("SELECT (unixepoch(createdAt)+600)*1000 AS ms FROM session WHERE id=?")
    .get(owner.session.id).ms;
  assert.equal(operation.expires, deadline);
  assert.equal(certify({ ...operation, phase: "check", ...result }).checked, true);
  assert.equal(await open().signInDevice(request, owner), null);
  const fresh = login();
  assert.equal(await open().signInDevice(operation.request, fresh), null);
  assert.ok(await open().signInDevice({ ...request, attempt: "43".repeat(32) }, fresh));
});

test("a changed roster or suspended login during verification cannot receive a grant", async t => {
  for (const change of ["suspend", "tip"]) {
    const { db, storage, request, owner, open } = await setup(t);
    const authority = open((input, checks) => {
      const facts = wasm(input, checks);
      assert.ok(facts.certified.message);
      if (change === "suspend") db.exec("UPDATE user SET suspended=1");
      else storage.sql.exec("UPDATE recovery_views SET tip=?", "fe".repeat(32));
      return facts;
    });
    assert.equal(await authority.signInDevice(request, owner), null);
  }
});

async function routed(t) {
  const { db, storage, request, owner } = await setup(t);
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
  const browser = body => accountRecovery(post("/account/recovery", body, { Origin: origin }), env, ctx, owner);
  const locate = (body, headers) => nativeDevice(post("/native/directory", body, headers), env, ctx);
  const redeem = (body, headers) => nativeDevice(post("/native/device", body, headers), env, ctx);
  return { browser, locate, redeem, request, origin, owner, storage, calls: () => calls };
}

async function credentials(browser) {
  const redirect_uri = "http://127.0.0.1:49321/lalia";
  const code_verifier = crypto.getRandomValues(new Uint8Array(32)).toBase64({ alphabet: "base64url", omitPadding: true });
  const code_challenge = Buffer.from(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(code_verifier)))
    .toString("base64url");
  const { code } = await (await browser({ kind: "native_code", code_challenge_method: "S256",
    code_challenge, redirect_uri })).json();
  return { code, redirect_uri, code_verifier };
}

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
if (trial) test("Linux installer receives the app's single routed receipt", async t => {
  const { browser, locate, redeem, origin, calls, request } = await routed(t);
  const app = spawn("dart", ["tool/sign_in_check.dart"], {
    cwd: new URL("../../app/", import.meta.url), stdio: ["pipe", "pipe", "inherit"],
    env: {
      ...process.env, LALIA_SIGN_IN: "", LALIA_RECOVERY_ORIGIN: origin, LALIA_RECOVERY_SERVICE: input.service,
    },
  });
  const closed = once(app, "close");
  t.after(async () => {
    if (app.exitCode === null && app.signalCode === null) app.kill();
    await closed;
  });
  const lines = createInterface({ input: app.stdout })[Symbol.asyncIterator]();
  const next = async () => JSON.parse((await lines.next()).value);
  const url = new URL(await next());
  assert.equal(url.origin + url.pathname, origin + "/account/native");
  const { redirect_uri, state, code_challenge, code_challenge_method } =
    Object.fromEntries(new URLSearchParams(url.hash.slice(1)));
  assert.match(redirect_uri, /^http:\/\/127\.0\.0\.1:\d+\/lalia$/);
  const auth = await browser({ kind: "native_code", redirect_uri, code_challenge, code_challenge_method });
  assert.equal(auth.status, 200);
  const { code } = await auth.json();
  const returned = await fetch(`${redirect_uri}?${new URLSearchParams({ code, state, iss: origin })}`,
    { redirect: "error" });
  assert.equal(returned.status, 200);
  await returned.text();
  const lookup = await next();
  const directory = await locate(lookup);
  assert.equal(directory.status, 200);
  app.stdin.write(await directory.text() + "\n");
  const body = await next();
  assert.deepEqual(body, { ...lookup, request: body.request });
  for (const field of ["network", "account", "tip"]) assert.equal(body.request[field], request[field]);
  const result = await redeem(body);
  assert.equal(result.status, 200);
  app.stdin.end(await result.text() + "\n");
  assert.equal((await lines.next()).done, true);
  assert.equal((await closed)[0], 0);
  assert.equal(calls(), 2);
});
