// Run explicitly with LALIA_PEER and LALIA_RECOVERY_AUTHORITY. Only
// synthetic local profiles, Discord logins and service keys are used.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { RecoveryAuthority } from "../recovery-authority.mjs";
import { challengeRecovery, enrollRecovery, indexDirectory, sign } from "../recovery-enrollment.mjs";
import { recoveryVerifier } from "../recovery-wasm.mjs";
import { sealRemoval } from "../rekey.mjs";
import { recoveryMigrations } from "./migrations.mjs";
import { profiles, run } from "./recovery-profiles.mjs";
import { recoveryStorage } from "./recovery-storage.mjs";

const day = 86400000;
const now = 1800000000000;
const { LALIA_PEER, LALIA_RECOVERY_AUTHORITY, LALIA_RECOVERY_WASM } = process.env;
assert.ok(LALIA_PEER && LALIA_RECOVERY_AUTHORITY);
const wasm = LALIA_RECOVERY_WASM &&
  recoveryVerifier(new WebAssembly.Module(readFileSync(LALIA_RECOVERY_WASM)));

function certify(input, checks) {
  const native = JSON.parse(run(LALIA_RECOVERY_AUTHORITY, [], JSON.stringify(input)));
  if (!wasm) return native;
  const facts = wasm(input, checks);
  assert.deepEqual(facts, native);
  return facts;
}

if (wasm) test("the Worker verifier rejects malformed and oversized requests", () => {
  assert.equal(wasm({}), null);
  assert.equal(wasm({ proof: "x".repeat(12 * 1024 * 1024) }), null);
  assert.equal(wasm({ proof: "é".repeat(6 * 1024 * 1024) }), null);
});

if (wasm) test("the Discord and device HTTP routes share the enrolled account and signed wait", async t => {
  const { service, routed, relay } = process.env.LALIA_RECOVERY_BUNDLE === "1"
    ? await (await import("./recovery-bundle.mjs")).recoveryBundle(t, LALIA_RECOVERY_WASM)
    : await (await import("./recovery-runtime.mjs")).recoveryRuntime(t, LALIA_RECOVERY_WASM);
  const { root, json, peer, file } = profiles(t, service);
  const challenge = await routed({ kind: "challenge" }, "enroll");
  const body = json("owner", ["prepare-enrollment", service, file(challenge), "create", "127.0.0.1:4501"]);
  const receipt = await routed({ kind: "enroll", body }, "enroll");
  const refresh = await routed({ kind: "challenge" }, "renew");
  const renewed = json("owner", ["renew-enrollment", service, file(refresh)]);
  assert.deepEqual(await routed({ kind: "enroll", body: renewed }, "renew"), receipt);
  json("owner", ["finish-enrollment", service, file(receipt)], peer("owner", ["recovery-code"]));
  const plan = () => json("owner", ["replacement-plan"]);
  assert.deepEqual(plan(), { attempt: 1, days: 7, prepared: false });
  // Copies made before preparation share the device ID, but cannot
  // regenerate the randomized wraps after the service signs a notice.
  for (const name of ["missing", "different"]) {
    cpSync(join(root, "owner"), join(root, name), { recursive: true });
  }
  const next = peer("owner", ["recovery-code"]);
  const prepare = ["replacement-package", "1"];
  const other = json("different", prepare, next);
  const packet = json("owner", prepare, next);
  assert.notEqual(other.operation.request.wraps, packet.operation.request.wraps);
  assert.deepEqual(plan(), { attempt: 1, days: 7, prepared: true });
  assert.deepEqual(json("owner", prepare, next), packet);
  peer("owner", prepare, peer("owner", ["recovery-code"]), true);
  const { operation, network, account, membership, proof } = packet;
  assert.deepEqual(Object.keys(packet).sort(), ["account", "membership", "network", "operation", "proof"]);
  const scope = { network, account };
  assert.deepEqual(json("owner", ["replacement-scope"]), scope);
  run(LALIA_PEER, [join(root, "owner"), "network", "replacement-scope"], "", true,
    { ...process.env, LALIA_RECOVERY_SERVICE: network });
  const upload = { kind: "advance", ...scope, membership, proof };
  const { local } = json("owner", ["devices"]);
  if (relay) await relay(local, false);
  await routed(upload, "unknown", 403);
  if (process.env.LALIA_RECOVERY_BUNDLE === "1") {
    const challenge = await routed({ kind: "challenge" }, "bob_signup");
    const body = json("bob", ["prepare-enrollment", service, file(challenge), "create", "127.0.0.1:4502"]);
    const receipt = await routed({ kind: "enroll", body }, "bob_signup");
    json("bob", ["finish-enrollment", service, file(receipt)], peer("bob", ["recovery-code"]));
    const { network, account, proof, membership } = json("bob", ["replacement-view"]);
    assert.equal(await routed({ kind: "advance", network, account, proof, membership }, "bob"), true);
    await routed(upload, "bob", 403);
  }
  await routed({ ...upload, membership: account }, "advance", 403);
  await routed({ ...upload, login: {} }, "advance", 400);
  await routed({ kind: "catch_up", ...scope }, "catch_up", 403);
  assert.equal(await routed(upload, "advance"), true);
  if (relay) await relay(local, true);
  assert.deepEqual(await routed({ kind: "catch_up", ...scope }, "catch_up"),
    { pin: proof.pin, directory: proof.directory });
  const apply = { kind: "apply", ...scope, proof, operation };
  if (process.env.LALIA_RECOVERY_BUNDLE === "1") {
    await routed(upload, "bob", 403);
    await routed({ kind: "catch_up", ...scope }, "bob", 403);
    await routed(apply, "bob", 403);
  }
  await routed({ ...apply, account: network }, "begin", 400);
  await routed(apply, "enroll", 403);
  const pending = await routed(apply, "begin");
  assert.deepEqual(Object.keys(pending).sort(), ["row", "signature"]);
  assert.equal(pending.row.phase, "pending");
  await routed(apply, "begin", 403);
  const status = { kind: "status", ...scope, authority: operation.request.authority };
  if (process.env.LALIA_RECOVERY_BUNDLE === "1") await routed(status, "bob", 403);
  const saved = await routed(status, "status");
  assert.deepEqual(saved.latest, pending);
  for (const name of ["missing", "different"]) {
    const notice = json(name, ["record-replacement-notice", file(saved)]);
    assert.equal(notice.this_device, true);
    peer(name, ["replacement-plan"], "", true);
    peer(name, prepare, next, true);
    assert.equal(json(name, ["stop-replacement", notice.binding]).kind, "cancel");
  }
  const read = json("owner", ["replacement-status", file(await routed({ kind: "status_challenge", ...scope }))]);
  assert.deepEqual(await routed({ kind: "signed_status", ...scope, read }), saved);
  const cancel = json("owner", ["cancel-replacement", file(saved.evidence)]);
  const stop = { ...apply, operation: cancel, proof: null };
  await routed(stop, null, 400);
  await routed(stop, "begin", 403);
  const confirmed = await routed(stop, "cancel");
  assert.equal(confirmed.row.phase, "cancelled");
  const cancelled = await routed(status, "status");
  assert.deepEqual(cancelled.latest, confirmed);
  assert.equal(json("owner", ["record-replacement-notice", file(cancelled)]).phase, "cancelled");
  assert.deepEqual(plan(), { attempt: 2, days: 7, prepared: false });
  peer("owner", prepare, next, true);
  peer("owner", ["approval-package", "1", file(saved)], next, true);
  peer("owner", ["approval-package", "1", file(cancelled)], next, true);
});

if (wasm && process.env.LALIA_RECOVERY_BUNDLE === "1" && process.env.CHROMIUM) {
  test("built recovery page exchanges real peer signup, replacement and cancellation JSON", async t => {
    const { chromium } = await import("playwright-core");
    const { recoveryBundle } = await import("./recovery-bundle.mjs");
    const { service, pageForLogin, routed, relay } = await recoveryBundle(t, LALIA_RECOVERY_WASM);
    const { root, json, peer, file } = profiles(t, service);
    const browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
    t.after(() => browser.close());
    async function copy(page, selector) {
      const field = page.locator(selector);
      await field.waitFor();
      return file(JSON.parse(await field.inputValue()));
    }
    const signup = await pageForLogin(browser);
    await signup.click("#get-challenge");
    const challenge = await copy(signup, "#challenge");
    const request = peer("owner", ["prepare-enrollment", service, challenge, "create", "127.0.0.1:4501"]);
    await signup.fill("#signup-request", request);
    await signup.check("#signup-consent");
    await signup.click("#enroll button");
    const code = peer("owner", ["recovery-code"]);
    json("owner", ["finish-enrollment", service, await copy(signup, "#receipt")], code);
    await signup.close();
    cpSync(join(root, "owner"), join(root, "behind"), { recursive: true });
    advanceFounder(peer, json);
    const start = await pageForLogin(browser);
    const replacement = peer("owner", ["replacement-package", "1"], peer("owner", ["recovery-code"]));
    await start.fill("#replacement-request", replacement);
    await start.click("#review-replacement button");
    await start.click("#advance-replacement");
    await start.click("#apply-replacement");
    const pending = json("owner", ["record-replacement-notice", await copy(start, "#replacement-status")]);
    assert.equal(pending.phase, "pending");
    await start.close();
    const stop = await pageForLogin(browser);
    const cursor = name => json(name, ["replacement-view"]).cursor;
    assert.notDeepEqual(cursor("owner"), cursor("behind"));
    await stop.fill("#catch-up-scope", peer("behind", ["replacement-scope"]));
    await stop.click("#review-catch-up button");
    await stop.click("#confirm-catch-up");
    peer("behind", ["merge-replacement-view", await copy(stop, "#catch-up-directory")]);
    assert.deepEqual(cursor("owner"), cursor("behind"));
    const cancel = peer("owner", ["stop-replacement", pending.binding]);
    await stop.fill("#cancel-request", cancel);
    await stop.click("#review-cancellation button");
    await stop.click("#confirm-cancellation");
    const ended = json("owner", ["record-replacement-notice", await copy(stop, "#cancel-status")]);
    assert.equal(ended.phase, "cancelled");
    assert.equal(ended.binding, pending.binding);
    peer("owner", ["check-recovery"], code);
    const devices = await pageForLogin(browser);
    const scope = json("owner", ["replacement-scope"]);
    const { local } = json("owner", ["devices"]);
    const requests = [];
    devices.on("request", req => {
      if (req.method() === "POST") requests.push(req.postDataJSON());
    });
    await devices.click("#manage-devices");
    const row = devices.locator("#network-devices li");
    assert.equal(await row.locator("code").textContent(), local);
    const remove = row.getByRole("button", { name: "Remove device" });
    devices.once("dialog", async dialog => {
      assert.ok(dialog.message().includes(local));
      assert.match(dialog.message(), /incomplete.*\n\nOffline.*\n\nThis is your last device/);
      await dialog.dismiss();
    });
    await remove.click();
    assert.ok(!requests.some(p => p.kind === "revoke_device"));
    await relay(local, true);
    devices.once("dialog", dialog => dialog.accept());
    await remove.click();
    await devices.locator("#status").filter({ hasText: "Device removed" }).waitFor();
    assert.match(await devices.locator("#network-devices").textContent(), /Replace your account key.*No active devices/);
    const [sent] = requests.filter(p => p.kind === "revoke_device");
    assert.deepEqual(Object.keys(sent.request).sort(), ["account", "device", "network", "public", "recovery", "tip", "wraps"]);
    assert.equal(sent.request.wraps, "");
    assert.ok(!JSON.stringify(requests).includes(code.trim()));
    await relay(local, false);
    const saved = await routed({ ...scope, kind: "catch_up" }, "after_removal");
    peer("owner", ["merge-replacement-view", file(saved)]);
    peer("owner", ["check-recovery"], code, true);
  });
}

if (wasm) test("workerd verifies enrollment and both approvals in a SQLite Durable Object", async t => {
  const { recoveryRuntime } = await import("./recovery-runtime.mjs");
  const { service, call, watch } = await recoveryRuntime(t, LALIA_RECOVERY_WASM);
  const { json, peer, file } = profiles(t, service);
  const challenge = await call({ kind: "challenge" });
  const body = json("owner", ["prepare-enrollment", service, file(challenge), "create", "127.0.0.1:4501"]);
  const receipt = await call({ kind: "enroll", body });
  const code = peer("owner", ["recovery-code"]);
  json("owner", ["finish-enrollment", service, file(receipt)], code);
  const next = peer("owner", ["recovery-code"]);
  const begin = json("owner", ["prepare-replacement", "1"], next);
  const { proof, network, account } = json("owner", ["replacement-view", "1"]);
  // Observation verifies the directory but ignores the attempt frontier.
  // Even a valid observation must fit the Worker budget for later replay.
  const oversized = {
    service, saved: [], operation: { kind: "observe", network, account },
    proof: { ...proof, frontier: Array(8500).fill(Array(32).fill(0)) },
  };
  assert.ok(JSON.parse(run(LALIA_RECOVERY_AUTHORITY, [], JSON.stringify(oversized))));
  assert.equal(wasm(oversized), null);
  const bad = structuredClone(proof);
  bad.directory.genesis[0] ^= 1;
  assert.equal(await call(begin, bad), null);
  const { row, signature } = await call(begin, proof);
  assert.equal(row.phase, "pending");
  const swapped = structuredClone(proof);
  // Same message and cached ID; another valid Ed25519 signature encoding.
  swapped.directory.genesis.splice(-64, 64, ...Buffer.from(signature, "hex"));
  const observe = { kind: "advance", network, account };
  assert.equal((await call(observe, swapped)).result, false);
  assert.equal((await call(observe, proof)).result, true);
  assert.equal(await call(begin, proof), null); // spent login
  assert.deepEqual(await call({ kind: "catch_up", network, account }),
    { pin: proof.pin, directory: proof.directory });
  const status = { kind: "status", network, account, authority: begin.request.authority };
  const { evidence, latest } = await call(status);
  assert.deepEqual(latest, { row, signature });
  assert.deepEqual(evidence, { request: begin.request, begin: begin.signatures, pending: latest });
  const read = json("owner", ["replacement-status", file(await call({ kind: "status_challenge" }))]);
  assert.deepEqual(await call({ kind: "signed_status", read }), { latest, evidence });
  assert.equal(await call({ kind: "signed_status", read }), null);
  assert.equal((await watch(read)).status, 403);
  const subscription = json("owner", ["replacement-status", file(await call({ kind: "status_challenge" }))]);
  const stream = await watch(subscription);
  assert.equal(stream.status, 200);
  assert.equal(stream.headers.get("cache-control"), "no-store");
  const delivery = stream.text();
  const approval = ["approval-package", "1", file({ latest, evidence })];
  const saved = ["saved-replacement-status", latest.row.binding];
  peer("owner", saved, "", true);
  peer("owner", approval, code, true);
  peer("owner", ["approval-package", "1", file({ latest: null, evidence })], next, true);
  const packet = json("owner", approval, next);
  assert.deepEqual(json("owner", saved), { latest, evidence });
  peer("owner", ["saved-replacement-status", network], "", true);
  assert.deepEqual(packet.proof, proof);
  const finalize = packet.operation;
  assert.deepEqual(finalize, json("owner", ["approve-replacement", "1", file(evidence)], next));
  const result = await call(finalize, packet.proof);
  assert.equal(result.row.phase, "finalized");
  assert.deepEqual((await delivery).trim().split("\n").map(line => JSON.parse(line)),
    [{ latest, evidence }, { refresh: true }]);
  const { evidence: complete, latest: confirmed } = await call(status);
  assert.deepEqual(confirmed, { row: result.row, signature: result.signature });
  assert.deepEqual(complete, { ...evidence, finalize: finalize.signatures, finalized: confirmed });
  const install = ["install-replacement-status", file({ latest: confirmed, evidence: complete })];
  json("owner", ["record-replacement-notice", install[1]]);
  assert.deepEqual(json("owner", saved), { latest: confirmed, evidence: complete });
  peer("owner", ["install-replacement-status", file({ latest, evidence: complete })], next, true);
  peer("owner", install, code, true);
  peer("owner", ["check-recovery"], code);
  peer("owner", install, next);
  peer("owner", install, next);
  peer("owner", saved, "", true);
  peer("owner", ["check-recovery"], next);
  peer("owner", ["check-recovery"], code, true);
});

// A genuine founder control changes the tip without changing the code.
function advanceFounder(peer, json) {
  const { tip } = json("owner", ["devices"]);
  peer("owner", ["revoke-discord", tip], "58" + "66".repeat(31));
}

// Produce a signed branch independently of the coordinator under test.
// Its saved frontier must not advance until the test delivers the proof.
function issuer({ service, privateKey, file, peer, json }, name) {
  const { network, account, proof, cursor: saved } = json(name, ["replacement-view"]);
  const review = operation => certify({ service, proof, saved, operation }).certified;
  async function issue(operation) {
    const { message, prefix } = review({ ...operation, phase: "issue" });
    const receipt = prefix + await sign(service, privateKey, Uint8Array.fromHex(message));
    const checked = review({ ...operation, phase: "check", receipt });
    proof.directory.changes.push(...checked.changes ?? [checked.change]);
    peer(name, ["merge-replacement-view", file(proof)]);
    return { ...checked, receipt };
  }
  return { network, account, proof, review, issue };
}

async function admitGuest(context, login) {
  const { db, service, privateKey, file, peer, json } = context;
  const { network, account, proof, review, issue } = issuer(context, "owner");
  const challenge = await challengeRecovery(db, service, privateKey, login);
  const body = json("guest", ["prepare-enrollment", service, file(challenge), "request",
    "127.0.0.1:4502", file(proof.pin)]);
  const receipt = await enrollRecovery(db, service, privateKey, login, body);
  const code = peer("guest", ["recovery-code"]);
  json("guest", ["finish-enrollment", service, file(receipt)], code);
  const { tip } = json("owner", ["devices"]);
  const role = { guild: "111", role: "222" };
  const delegation = peer("owner", ["delegate-discord-admission", tip], JSON.stringify(role)).split(":")[2];
  const op = { kind: "admit", ...role, delegation };
  const { predicate } = review({ ...op, phase: "offer", request: { network, account } });
  const offer = { admission: { network_pin: proof.pin, account, tip, predicate } };
  const request = json("guest", ["prepare-admission", service, file(offer)]);
  const added = await issue({ ...op, request });
  peer("guest", ["finish-admission", service, file({
    network_pin: proof.pin, account: added.account, confirmed_directory: proof.directory,
  })]);
  return code;
}

async function secureFixture(t, { guest = false } = {}) {
  const { recoveryRuntime } = await import("./recovery-runtime.mjs");
  const { root, json, peer, file } = profiles(t);
  const ca = join(root, "ca.pem");
  const openssl = (...args) => execFileSync("openssl", args, { cwd: root, stdio: "pipe" });
  const key = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"];
  openssl("req", "-x509", ...key, "-keyout", "ca.key", "-out", ca, "-days", "1",
    "-subj", "/CN=Local Recovery Test", "-addext", "basicConstraints=critical,CA:TRUE");
  openssl("req", "-new", ...key, "-keyout", "server.key", "-out", "server.csr", "-subj", "/CN=localhost");
  writeFileSync(join(root, "test.ext"), "subjectAltName=IP:127.0.0.1,DNS:localhost\n");
  openssl("x509", "-req", "-in", "server.csr", "-CA", ca, "-CAkey", "ca.key", "-CAcreateserial",
    "-extfile", "test.ext", "-out", "server.pem", "-days", "1");
  const { service, call, origin, watch, db, user, privateKey } = await recoveryRuntime(t, LALIA_RECOVERY_WASM, {
    tls: { host: "127.0.0.1", httpsKey: readFileSync(join(root, "server.key"), "utf8"),
      httpsCert: readFileSync(join(root, "server.pem"), "utf8") },
  });
  assert.match(origin, /^https:\/\/127\.0\.0\.1:\d+$/);
  const challenge = await call({ kind: "challenge" });
  const body = json("owner", ["prepare-enrollment", service, file(challenge), "create", "127.0.0.1:4501"]);
  const receipt = await call({ kind: "enroll", body });
  const code = peer("owner", ["recovery-code"]);
  json("owner", ["finish-enrollment", service, file(receipt)], code);
  if (guest) {
    await admitGuest({ db, service, privateKey, file, peer, json }, { user, session: { id: "renew", userId: user.id } });
    routes("guest", { [json("owner", ["devices"]).local]: "127.0.0.1:4501" });
    routes("owner", { [json("guest", ["devices"]).local]: "127.0.0.1:4502" });
  }
  // Substitute loopback addresses for relay lookup, supplying no membership evidence.
  function routes(name, routes) {
    const path = join(root, name, "network.json");
    const profile = JSON.parse(readFileSync(path));
    writeFileSync(path, JSON.stringify({ ...profile, routes }));
  }
  const next = peer("owner", ["recovery-code"]);
  const begin = json("owner", ["prepare-replacement", "1"], next);
  const { proof, network, account } = json("owner", ["replacement-view", "1"]);
  const status = () => call({ kind: "status", network, account, authority: begin.request.authority });
  const profile = join(root, "owner");
  const env = { ...process.env, LALIA_RECOVERY_SERVICE: service, LALIA_RECOVERY_ORIGIN: origin,
    LALIA_RECOVERY_CA: ca, NO_PROXY: "127.0.0.1" };
  const open = (pin, name = "owner") => openChat(t, join(root, name), { ...env, LALIA_RECOVERY_SERVICE: pin });
  return { root, profile, env, service, call, watch, open, json, peer, file, begin, code, next, proof, status, routes };
}

function openChat(t, path, env) {
  const child = spawn(LALIA_PEER, [path], { env });
  const closed = once(child, "close");
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  child.stderr.resume();
  async function snapshot() {
    const { value, done } = await lines.next();
    assert.ok(!done, "peer closed before delivering a recovery notice");
    return JSON.parse(value);
  }
  async function close() {
    if (!child.stdin.writableEnded) child.stdin.end();
    assert.deepEqual(await closed, [0, null]);
  }
  t.after(close);
  return { stdin: child.stdin, snapshot, alert: async () => (await snapshot()).network_replacement, close };
}

if (wasm) test("a member and a returning sibling learn a sign-in through the coordinator alone", async t => {
  const { service, call, json, peer, file, begin, proof, root, env, code, routes } = await secureFixture(t, { guest: true });
  const { network, account } = begin.request;
  const scope = { network, account };
  assert.ok(await call({ ...scope, kind: "confirm_view" }, proof));
  const location = file({ network_pin: proof.pin, account, confirmed_directory: proof.directory });
  const step = command => ["sign-in", service, file(command), location];
  const request = json("new", step({ prepare: "127.0.0.1:4503" }));
  const endpoint = Uint8Array.from(request.device.endpoint).toHex();
  // No relay or exchanged address for "new". The owner is offline and
  // the installer will not receive its receipt until the guest learns it.
  const alone = name => openChat(t, join(root, name), { ...env, LALIA_RELAY: "direct" });
  const guest = alone("guest");
  guest.stdin.write('{"op":"snapshot","seq":1}\n');
  const before = await guest.snapshot();
  assert.equal(before.network_members[endpoint], undefined);
  const { receipt } = await call({ kind: "sign_in", request });
  let view;
  do {
    view = await guest.snapshot();
    assert.equal(view.network_replacement, undefined);
    assert.equal(view.network_sign_in, undefined);
  } while (!view.network_members[endpoint]);
  assert.equal(view.network_member_count, 2);
  assert.equal(view.routes[endpoint], undefined);
  await guest.close();
  peer("new", step({ finish: { attempt: request.attempt, receipt } }));
  const tip = json("new", ["devices"]).tip;
  assert.equal(json("guest", ["devices"]).tip, tip);

  // Only the two devices below can reach each other.
  routes("guest", { [endpoint]: "127.0.0.1:4503" });
  routes("new", { [before.local_endpoint]: "127.0.0.1:4502" });
  routes("owner", {});
  const reader = alone("guest");
  const writer = alone("new");
  for (const [seq, chat] of ["#safe-mode", "#general"].entries()) {
    writer.stdin.write(JSON.stringify({ op: "submit", seq: seq + 1, chat, id: chat, text: chat }) + "\n");
  }
  do {
    view = await reader.snapshot();
  } while (!["#safe-mode", "#general"].every(text =>
    view.rows.some(row => row.author === endpoint && row.text === text)));
  assert.equal(view.routes[endpoint].status, "online");
  assert.equal(await call({ kind: "both_heads" }), true);
  await writer.close();

  const owner = alone("owner");
  do {
    view = await owner.snapshot();
  } while (!view.network_sign_in);
  assert.equal(view.network_sign_in.endpoint, endpoint);
  assert.equal(view.network_sign_in.remove_at, undefined);
  const review = await call({ ...scope, kind: "devices" });
  assert.equal(review.tip, tip);
  const target = review.devices.find(row => row.endpoint === endpoint);
  assert.equal(target.witnesses, 2);
  const module = new WebAssembly.Module(readFileSync(join(dirname(LALIA_RECOVERY_WASM), "lalia_rekey.wasm")));
  const packet = sealRemoval(module, review, target.device);
  const result = await call({ kind: "revoke_device", request: packet });
  assert.equal(result.device, target.device);
  assert.equal(result.change.action.Revoke.heads.length, 2);
  do {
    view = await owner.snapshot();
  } while (view.network_members[endpoint]);
  assert.equal(view.error, null);
  assert.equal(view.network_sign_in, undefined);
  do {
    view = await reader.snapshot();
  } while (view.network_members[endpoint]);
  assert.equal(view.routes[endpoint], undefined);
  for (const chat of ["#safe-mode", "#general"]) assert.ok(view.rows.some(row => row.text === chat));
  await reader.close();
  await owner.close();
  const removed = json("owner", ["devices"]).tip;
  assert.notEqual(removed, tip);
  assert.equal(json("guest", ["devices"]).tip, removed);
  peer("owner", ["check-recovery"], code);
  // No peer routes. The coordinator must be able to retire an offline
  // installation without serving it an unrestricted directory or status.
  routes("new", {});
  const retired = alone("new");
  do {
    view = await retired.snapshot();
  } while (view.network_read_only !== "This device was removed");
  assert.equal(view.network_members[endpoint], undefined);
  await retired.close();
  const reopened = openChat(t, join(root, "new"), { ...process.env, LALIA_RELAY: "direct" });
  reopened.stdin.write('{"op":"snapshot","seq":1}\n');
  assert.equal((await reopened.snapshot()).network_read_only, "This device was removed");
  await reopened.close();
});

// Test each new authority independently: a cut following a service addition
// would let a reader fail on the addition without ever seeing the cut.
const previous = process.env.LALIA_PRE_SERVICE_PEER;
function checkDowngrade(profile, merge, publish) {
  const old = (args, fail = false) => run(previous, [profile, "network", ...args], "", fail);
  const contents = () => readdirSync(profile, { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile()).map(entry => join(entry.parentPath, entry.name)).sort()
    .map(path => [path, createHash("sha256").update(readFileSync(path)).digest("hex")]);
  const initial = JSON.parse(old(["devices"])).tip;
  const before = contents();
  old(merge, true);
  assert.deepEqual(contents(), before);
  assert.equal(JSON.parse(old(["devices"])).tip, initial);
  publish();
  const published = contents();
  old(["devices"], true);
  run(previous, [profile], '{"op":"snapshot","seq":1}\n', true);
  assert.deepEqual(contents(), published);
}

if (wasm && previous) for (const control of ["service-add", "service-revoke"]) {
  test(`the pre-service reader refuses ${control} before and after publication`, async t => {
    const { profile, service, call, json, peer, file, begin, proof, code } = await secureFixture(t);
    const { network, account } = begin.request;
    const scope = { network, account };
    const initial = json("owner", ["devices"]).tip;
    assert.equal(initial, JSON.parse(run(previous, [profile, "network", "devices"])).tip);
    assert.ok(await call({ ...scope, kind: "confirm_view" }, proof));
    if (control === "service-add") {
      const location = file({ network_pin: proof.pin, account, confirmed_directory: proof.directory });
      const request = json("new", ["sign-in", service, file({ prepare: "127.0.0.1:4502" }), location]);
      assert.ok((await call({ kind: "sign_in", request })).receipt);
    } else {
      const review = await call({ ...scope, kind: "devices" });
      const module = new WebAssembly.Module(readFileSync(join(dirname(LALIA_RECOVERY_WASM), "lalia_rekey.wasm")));
      const request = sealRemoval(module, review, review.devices[0].device);
      assert.ok((await call({ kind: "revoke_device", request })).change);
    }
    const view = await call({ ...scope, kind: "catch_up" });
    const merge = ["merge-replacement-view", file(view)];
    checkDowngrade(profile, merge, () => peer("owner", merge));
    assert.deepEqual(JSON.parse(readFileSync(join(profile, "network.json"))).directory, view.directory);
    if (control === "service-add") {
      peer("owner", ["check-recovery"], code);
    } else {
      const client = openChat(t, profile, { ...process.env, LALIA_RELAY: "direct" });
      client.stdin.write('{"op":"snapshot","seq":1}\n');
      assert.equal((await client.snapshot()).network_read_only, "This device was removed");
      await client.close();
    }
  });
}

// The local HTTPS server needs the event loop while the peer commits.
async function changeKey(profile, env, args, codes = "") {
  const child = spawn(LALIA_PEER, [profile, "network", ...args], { env });
  const closed = once(child, "close");
  let out = "", err = "";
  child.stdout.on("data", data => { out += data; });
  child.stderr.on("data", data => { err += data; });
  child.stdin.end(codes);
  const [exit, signal] = await closed;
  assert.equal(signal, null);
  assert.equal(out, "");
  for (const code of codes.split("\n").filter(Boolean)) assert.ok(!err.includes(code));
  return exit === 0;
}

if (wasm) test("after the last device leaves, sign in, unlock and replace the key without pairing", async t => {
  const { service, call, json, peer, file, begin, proof, root, code, env } = await secureFixture(t);
  const { network, account } = begin.request;
  const scope = { network, account };
  assert.ok(await call({ ...scope, kind: "confirm_view" }, proof));
  const review = await call({ ...scope, kind: "devices" });
  const module = new WebAssembly.Module(readFileSync(join(dirname(LALIA_RECOVERY_WASM), "lalia_rekey.wasm")));
  const packet = sealRemoval(module, review, review.devices[0].device);
  assert.equal(packet.wraps, "");
  assert.ok(await call({ kind: "revoke_device", request: packet }));
  const { pin, directory } = await call({ ...scope, kind: "catch_up" });
  const location = file({ network_pin: pin, account, confirmed_directory: directory });
  const step = command => ["sign-in", service, file(command), location];
  const request = json("fresh", step({ prepare: "127.0.0.1:4502" }));
  const { receipt } = await call({ kind: "sign_in", request });
  peer("fresh", step({ finish: { attempt: request.attempt, receipt } }));
  const profile = join(root, "fresh");
  const checkWarning = async (expected = true) => {
    const client = openChat(t, profile, { ...process.env, LALIA_RELAY: "direct" });
    client.stdin.write('{"op":"snapshot","seq":1}\n');
    const snapshot = await client.snapshot();
    assert.equal(snapshot.network_replace_account_key === true, expected);
    assert.ok(!snapshot.network_read_only);
    await client.close();
  };
  await checkWarning();
  peer("fresh", ["unlock-history"], peer("fresh", ["recovery-code"]), true);
  assert.ok(!existsSync(join(profile, "network.history-key")));
  peer("fresh", ["unlock-history"], code);
  assert.ok(readFileSync(join(profile, "network.history-key")).equals(readFileSync(join(root, "owner", "network.history-key"))));
  assert.equal(readFileSync(join(profile, "network.history-keys", packet.public)).length, 32);
  await checkWarning();

  const devices = () => json("fresh", ["devices"]);
  const before = devices();
  assert.equal(before.replace_account_key, true);
  assert.equal(before.can_revoke, false);
  const replace = ["replace-account-key", before.tip];
  const fresh = peer("fresh", ["recovery-code"]);
  const codes = `${code}\n${fresh}`;
  peer("fresh", ["replace-account-key", "00".repeat(32)], codes, true);
  peer("fresh", replace, `${fresh}\n${code}`, true);
  peer("fresh", replace, `${code}\n${code}`, true);
  peer("fresh", ["finish-account-key", before.tip], "", true);
  assert.deepEqual(devices(), before);
  const staged = join(profile, "network.root.pending");
  assert.ok(!existsSync(staged));

  // Losing confirmation must leave the old local authority intact. Retry
  // the same signed reset without preparing another root or asking for codes.
  await call({ kind: "lose_next_advance_reply" });
  assert.equal(await changeKey(profile, env, replace, codes), false);
  assert.equal(devices().tip, before.tip);
  assert.equal(devices().finish_account_key, true);
  assert.equal((await call({ ...scope, kind: "devices" })).replace_account_key, false);
  const retry = ["finish-account-key", before.tip];
  const saved = readFileSync(staged);
  assert.equal(await changeKey(profile, env, replace, codes), false);
  assert.ok(readFileSync(staged).equals(saved));
  // Interrupt again after publishing the reset but before installing the seed.
  const key = join(profile, "network.root");
  mkdirSync(key);
  assert.equal(await changeKey(profile, env, retry), false);
  rmdirSync(key);
  assert.ok(existsSync(staged));
  const committed = devices();
  assert.notEqual(committed.tip, before.tip);
  assert.equal(committed.finish_account_key, true);
  assert.equal(committed.replace_account_key, false);
  assert.deepEqual(committed.devices, before.devices);
  peer("fresh", replace, codes, true);
  peer("fresh", ["finish-account-key", before.tip], "", true);
  peer("fresh", ["finish-account-key", committed.tip]);
  assert.ok(!existsSync(staged));
  assert.equal(devices().finish_account_key, false);
  assert.equal(devices().tip, committed.tip);
  assert.equal(devices().can_revoke, false);
  peer("fresh", ["pair-offer"], "", true);
  peer("fresh", ["check-recovery"], code, true);
  peer("fresh", ["check-recovery"], fresh);
  await checkWarning(false);
  const updated = json("fresh", ["replacement-view"]).proof;
  assert.equal(updated.directory.changes.length, directory.changes.length + 2); // sign-in + reset
  assert.deepEqual((await call({ ...scope, kind: "catch_up" })).directory, updated.directory);
  const confirmed = await call({ ...scope, kind: "devices" });
  assert.equal(confirmed.replace_account_key, false);
  assert.deepEqual(confirmed.devices.map(d => d.device), before.devices.map(d => d.device));
});

if (wasm) test("replacing a removed signup key keeps both signed-in siblings and no other device", async t => {
  const { service, call, json, peer, file, begin, proof, code, next, env, root } = await secureFixture(t);
  const { network, account } = begin.request;
  const scope = { network, account };
  assert.ok(await call({ ...scope, kind: "confirm_view" }, proof));
  const signup = (await call({ ...scope, kind: "devices" })).devices[0].device;
  const siblings = ["first", "second"];
  for (const [i, name] of siblings.entries()) {
    const { pin, directory } = await call({ ...scope, kind: "catch_up" });
    const location = file({ network_pin: pin, account, confirmed_directory: directory });
    const step = command => ["sign-in", service, file(command), location];
    const request = json(name, step({ prepare: `127.0.0.1:${4502 + i}` }));
    const { receipt } = await call({ kind: i ? "sign_in2" : "sign_in", request });
    peer(name, step({ finish: { attempt: request.attempt, receipt } }));
  }
  const review = await call({ ...scope, kind: "devices" });
  const module = new WebAssembly.Module(readFileSync(join(dirname(LALIA_RECOVERY_WASM), "lalia_rekey.wasm")));
  const request = sealRemoval(module, review, signup);
  assert.ok(await call({ kind: "revoke_device", request }));
  const { pin, directory } = await call({ ...scope, kind: "catch_up" });
  for (const name of siblings) peer(name, ["merge-replacement-view", file({ pin, directory })]);
  const before = json("first", ["devices"]);
  assert.equal(before.devices.length, 2);
  const offer = file(json("second", ["recovery-offer", before.local]));
  const checked = json("empty", ["recovery-review", offer]);
  assert.equal(checked.sign_in_required, true);
  peer("empty", ["recover", "127.0.0.1:4504", offer, checked.tip, checked.helper.endpoint], `${code}\n${next}`, true);
  const codes = [next, peer("second", ["recovery-code"])];
  const results = await Promise.all(siblings.map((name, i) => changeKey(join(root, name), env,
    ["replace-account-key", before.tip], `${code}\n${codes[i]}`)));
  assert.equal(results.filter(Boolean).length, 1);
  const winner = results.indexOf(true);
  const other = siblings[1 - winner];
  const updated = json(siblings[winner], ["replacement-view"]).proof;
  assert.deepEqual((await call({ ...scope, kind: "catch_up" })).directory, updated.directory);
  assert.equal(json(other, ["devices"]).tip, before.tip);
  assert.equal(await changeKey(join(root, other), env, ["finish-account-key", before.tip]), false);
  peer(other, ["merge-replacement-view", file(updated)]);
  assert.equal(json(other, ["devices"]).finish_account_key, false);
  for (const name of siblings) {
    peer(name, ["check-recovery"], codes[winner]);
    peer(name, ["check-recovery"], codes[1 - winner], true);
  }
  const confirmed = await call({ ...scope, kind: "devices" });
  assert.equal(confirmed.replace_account_key, false);
  assert.deepEqual(confirmed.devices.map(d => d.device).sort(), before.devices.map(d => d.device).sort());
});

if (wasm) test("live chat receives and saves a replacement change over local HTTPS", async t => {
  const { profile, service, call, watch, open, json, file, begin, next, proof, status } = await secureFixture(t);
  assert.equal((await call(begin, proof)).row.phase, "pending");
  const pending = await status();
  const finalize = json("owner", ["approve-replacement", "1", file(pending.evidence)], next);
  const otherRead = json("owner", ["replacement-status", file(await call({ kind: "status_challenge" }))]);
  const wrong = await open(begin.request.signer);
  assert.deepEqual(await wrong.alert(), { phase: "unavailable" });
  await wrong.close();
  assert.equal(existsSync(join(profile, "network.recovery-cursor")), false);
  const live = await open(service);
  assert.deepEqual(await live.alert(), { ...pending.latest.row, known_initiator: true, this_device: true });
  assert.ok(existsSync(join(profile, "network.recovery-cursor")));
  const terminal = await call(finalize, proof);
  assert.equal(terminal.row.phase, "finalized");
  const row = await live.alert();
  assert.deepEqual(row, { ...terminal.row, known_initiator: true, this_device: true });
  // A second connection from the same device closes the first without
  // a refresh. Keep the verified evidence visible alongside the outage.
  const other = await watch(otherRead);
  assert.equal(other.status, 200);
  assert.deepEqual(await live.alert(), { ...row, live_status_lost: true });
  await other.body.cancel();
  await live.close();
  assert.deepEqual(json("owner", ["replacement-alert"]), row);
});

if (wasm) test("a new peer connection restores live recovery notices without a roster change", async t => {
  const { service, call, watch, open, json, file, begin, proof, status, next } = await secureFixture(t, { guest: true });
  const pending = await call(begin, proof);
  const otherRead = json("owner", ["replacement-status", file(await call({ kind: "status_challenge" }))]);
  const finalize = json("owner", ["approve-replacement", "1", file((await status()).evidence)], next);
  const owner = await open(service);
  const notice = { ...pending.row, known_initiator: true, this_device: true };
  assert.deepEqual(await owner.alert(), notice);
  const other = await watch(otherRead);
  assert.equal(other.status, 200);
  assert.deepEqual(await owner.alert(), { ...notice, live_status_lost: true });
  await other.body.cancel();
  const guest = await open(service, "guest");
  let view;
  do {
    view = await owner.snapshot();
    assert.equal(view.network_replacement.binding, notice.binding);
  } while (view.network_replacement.live_status_lost);
  assert.ok(Object.values(view.routes).some(route => route.status === "online"));
  assert.deepEqual(view.network_replacement, notice);
  const terminal = await call(finalize, proof);
  do {
    view = await owner.snapshot();
    assert.ok(!view.network_replacement.live_status_lost);
  } while (view.network_replacement.phase === "pending");
  assert.deepEqual(view.network_replacement, { ...terminal.row, known_initiator: true, this_device: true });
  await guest.close();
  await owner.close();
});

if (wasm) test("an old code stops the displayed live attempt over HTTPS without a Discord login", async t => {
  const { root, profile, env, service, call, open, json, peer, begin, code, next, proof, status } = await secureFixture(t);
  const live = await open(service);
  assert.equal(await live.alert(), undefined);
  assert.equal((await call(begin, proof)).row.phase, "pending");
  const pending = await live.alert();
  assert.equal(pending.phase, "pending");
  await live.close();
  const backup = join(root, "backup");
  cpSync(profile, backup, { recursive: true });
  const stale = join(root, "stale");
  cpSync(profile, stale, { recursive: true });
  async function stop(path, input, binding, config = env, expected = true) {
    const child = spawn(LALIA_PEER, [path, "network", "send-stop-replacement-code", binding], { env: config });
    const closed = once(child, "close");
    let out = "", err = "";
    child.stdout.on("data", data => { out += data; });
    child.stderr.on("data", data => { err += data; });
    child.stdin.end(input);
    const [exit, signal] = await closed;
    assert.equal(signal, null);
    assert.equal(exit === 0, expected);
    assert.ok(!out.includes(input) && !err.includes(input));
    if (expected) return JSON.parse(out);
    assert.equal(out, "");
  }
  await stop(profile, next, pending.binding, env, false);
  await stop(profile, code, pending.device, env, false);
  await stop(profile, code, pending.binding, { ...env, LALIA_RECOVERY_CA: join(root, "server.pem") }, false);
  assert.equal((await status()).latest.row.phase, "pending");
  assert.deepEqual(json("owner", ["replacement-alert"]), pending);
  const cancelled = await stop(profile, code, pending.binding);
  assert.equal(cancelled.phase, "cancelled");
  assert.equal(cancelled.binding, pending.binding);
  assert.equal(cancelled.by, "old_code");
  assert.deepEqual(json("owner", ["replacement-alert"]), cancelled);
  assert.deepEqual(cancelled, { ...(await status()).latest.row, this_device: true, known_initiator: true });
  // Recover a lost reply using the saved pending status, without a second transition.
  const posts = () => call({ kind: "cancellation_posts" });
  assert.equal(await posts(), 1);
  assert.deepEqual(await stop(backup, code, pending.binding), cancelled);
  assert.equal(await posts(), 1);
  const second = json("owner", ["prepare-replacement", "2"], peer("owner", ["recovery-code"]));
  const newer = await call(second, proof);
  assert.equal(newer.row.phase, "pending");
  await stop(stale, code, pending.binding, env, false);
  assert.deepEqual(json("stale", ["replacement-alert"]), { ...newer.row, known_initiator: true, this_device: true });
  assert.equal(await posts(), 1);
});

async function fixture(t) {
  const { root, peer, json, file } = profiles(t);
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  db.exec(recoveryMigrations.join("\n"));
  const user = { id: "test-owner", discordId: "123456789012345678" };
  db.prepare(`INSERT INTO user(id,name,email,emailVerified,recoveryBlocked,discordId,createdAt,updatedAt)
    VALUES (?, 'Owner','owner@example.org',0,1,?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(user.id, user.discordId);
  db.prepare(`INSERT INTO account(id,accountId,providerId,userId,createdAt,updatedAt)
    VALUES ('discord',?,'discord',?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(user.discordId, user.id);
  function login(owner = user) {
    const id = crypto.randomUUID();
    db.prepare(`INSERT INTO session(id,userId,token,discordSignIn,createdAt,updatedAt,expiresAt)
      VALUES (?,?,?,1,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,datetime('now','+1 day'))`)
      .run(id, owner.id, crypto.randomUUID());
    return { user: owner, session: { id, userId: owner.id } };
  }
  const { privateKey, publicKey } = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
  const service = new Uint8Array(await crypto.subtle.exportKey("raw", publicKey)).toHex();
  const storage = recoveryStorage(t);
  const open = () => new RecoveryAuthority({ storage, db, service, privateKey, certify });
  const login1 = login();
  const signup = await challengeRecovery(db, service, privateKey, login1);
  const body = json("owner", ["prepare-enrollment", service, file(signup), "create", "127.0.0.1:4501"]);
  const receipt = await enrollRecovery(db, service, privateKey, login1, body);
  assert.equal(receipt.link, body.link);
  const code = peer("owner", ["recovery-code"]);
  json("owner", ["finish-enrollment", service, file(receipt)], code);
  peer("owner", ["check-recovery"], code);
  const endpoint = json("owner", ["devices"]).local;
  const branch = name => issuer({ service, privateKey, file, peer, json }, name);
  async function addLaptop(name = "laptop", unlock = code, source = "owner") {
    const { account, proof, issue } = branch(source);
    const location = file({ network_pin: proof.pin, account, confirmed_directory: proof.directory });
    const step = command => ["sign-in", service, file(command), location];
    const request = json(name, step({ prepare: "127.0.0.1:4502" }));
    const issued = Date.now();
    const { receipt } = await issue({ kind: "sign_in", request, issued, expires: issued + 600000 });
    peer(name, step({ finish: { attempt: request.attempt, receipt } }));
    peer(name, ["unlock-history"], unlock);
    return Uint8Array.from(request.device.endpoint).toHex();
  }
  async function retire(target, name = "owner") {
    const { network, account, review, issue } = branch(name);
    const view = review({ kind: "devices", request: { network, account } });
    const { device } = view.devices.find(d => d.endpoint === target);
    const request = wasm
      ? sealRemoval(new WebAssembly.Module(readFileSync(join(dirname(LALIA_RECOVERY_WASM), "lalia_rekey.wasm"))), view, device)
      : JSON.parse(run(LALIA_RECOVERY_AUTHORITY, ["--seal-removal"], JSON.stringify({ view, device })));
    await issue({ kind: "revoke_device", request, heads: [] });
  }
  function prepare(name, attempt) {
    const next = peer(name, ["recovery-code"]);
    const begin = json(name, ["prepare-replacement", String(attempt)], next);
    function proof(source = name) {
      const args = ["replacement-view"];
      if (source === name) args.push(String(attempt));
      const view = json(source, args);
      assert.equal(view.network, begin.request.network);
      assert.equal(view.account, begin.request.account);
      assert.deepEqual(Object.keys(view.proof).sort(), source === name
        ? ["directory", "frontier", "pin"] : ["directory", "pin"]);
      return view.proof;
    }
    const status = (who = login()) => open().status(begin.request, who);
    const evidence = async () => (await status()).evidence;
    return { next, begin, proof, evidence, status };
  }
  const offer = (helper = "owner") => {
    const path = file(json(helper, ["recovery-offer", endpoint]));
    const { tip } = json("unused", ["recovery-review", path]);
    return [path, tip];
  };
  const apply = (op, proof, time = now, who = login()) => open().apply(op, proof, { login: who, now: time });
  let checks = 0;
  const connected = new RecoveryAuthority({ storage, db, service, privateKey, certify(...args) {
    checks++;
    return certify(...args);
  } });
  const advance = (scope, proof) => connected.advance(scope, proof);
  const watch = query => connected.watchStatus(query, now);
  const catchUp = (scope, who = login()) => open().catchUp(scope, who);
  const challenge = (at = now) => open().statusChallenge(at);
  const uploadChallenge = () => connected.advanceChallenge(now);
  const upload = (scope, proof, authorization, at = now) =>
    connected.advanceStep(scope, proof, { authorization, now: at });
  const confirm = ({ network, account, proof, membership }) =>
    connected.advanceStep({ network, account }, proof, { login: login(), membership });
  const read = (body, at = now) => open().signedStatus(body, at);
  return { root, code, endpoint, addLaptop, retire, file, prepare, peer, json, offer, apply, advance, service, catchUp,
    challenge, read, watch, uploadChallenge, upload, confirm, checks: () => checks,
    db, login, open, privateKey };
}

async function delegatedGuest(t) {
  const { db, root, service, privateKey, login, open, file, json, peer, confirm } = await fixture(t);
  const founder = json("owner", ["replacement-view"]);
  assert.equal(await confirm(founder), true);
  const { tip } = json("owner", ["devices"]);
  const predicate = JSON.stringify({ guild: "111", role: "222" });
  const delegate = "delegate-discord-admission";
  peer("owner", [delegate, "00".repeat(32)], predicate, true);
  const env = {
    DISCORD_ADMISSION: peer("owner", [delegate, tip], predicate),
    DISCORD_GUILD_ID: "111", DISCORD_ROLE_ID: "222",
  };
  const user = { id: "guest", discordId: "123456789012345679" };
  db.prepare(`INSERT INTO user(id,name,email,emailVerified,recoveryBlocked,discordId,createdAt,updatedAt)
    VALUES ('guest','Guest','guest@example.org',0,1,?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(user.discordId);
  db.prepare(`INSERT INTO account(id,accountId,providerId,userId,createdAt,updatedAt)
    VALUES ('guest-discord',?,'discord','guest',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).run(user.discordId);
  const first = login(user);
  const challenge = await challengeRecovery(db, service, privateKey, first);
  const enrollment = json("guest", ["prepare-enrollment", service, file(challenge), "request",
    "127.0.0.1:4537", file(founder.proof.pin), "--name", "Guest"]);
  const receipt = await enrollRecovery(db, service, privateKey, first, enrollment);
  const code = peer("guest", ["recovery-code"]);
  json("guest", ["finish-enrollment", service, file(receipt)], code);
  return { db, root, service, privateKey, login, open, file, json, peer, founder, tip, predicate,
    delegate, env, user, code, receipt };
}

test("a linked peer installs only its exact delegated membership and keeps its recovery keys", async t => {
  const { db, root, service, login, open, file, json, peer, founder, tip, predicate,
    delegate, env, user, code } = await delegatedGuest(t);
  const fresh = login(user);
  db.prepare("UPDATE session SET discordRole = ? WHERE id = ?").run(`${user.discordId}:111:222`, fresh.session.id);
  const offer = await open().discordAdmission(null, fresh, env, true);
  assert.equal(offer.admission.tip, tip);
  const prepare = ["prepare-admission", service, file(offer)];
  const pending = ["pending-admission", service];
  assert.equal(json("guest", pending), null);
  const wrong = structuredClone(offer);
  wrong.admission.network_pin.genesis[0] ^= 1;
  peer("guest", ["prepare-admission", service, file(wrong)], "", true);
  const packet = json("guest", prepare);
  assert.ok(!JSON.stringify(packet).includes("127.0.0.1"));
  assert.deepEqual(json("guest", prepare), packet);
  assert.deepEqual(json("guest", pending), packet);
  assert.equal(await open().discordAdmission(packet, fresh, env, true), null);
  peer("owner", ["rotate-root"], "", true);
  assert.ok(!existsSync(join(root, "owner", "network.root.pending")));
  assert.equal(json("owner", ["devices"]).tip, tip);
  advanceFounder(peer, json);
  const next = json("owner", ["replacement-view"]);
  assert.equal(await open().advance(next, next.proof), true);
  const invalid = { ...env, DISCORD_ADMISSION: env.DISCORD_ADMISSION.slice(0, -2) };
  assert.equal(await open().discordAdmission(packet, fresh, invalid, true), null);
  const current = json("owner", ["devices"]).tip;
  env.DISCORD_ADMISSION = peer("owner", [delegate, current], predicate);
  assert.equal(await open().discordAdmission(packet, fresh, env, false), null);
  const refreshed = await open().discordAdmission(packet, fresh, env, true);
  assert.equal(refreshed.admission.tip, current);
  const replacement = json("guest", ["prepare-admission", service, file(refreshed)]);
  assert.notDeepEqual(replacement.guest.attempt, packet.guest.attempt);
  assert.deepEqual(json("guest", pending), replacement);
  const { account, proof } = await open().discordAdmission(replacement, fresh, env, false);
  const location = { account, network_pin: proof.pin, confirmed_directory: proof.directory };
  const finish = (reply, fail = false) => peer("guest", ["finish-admission", service, file(reply)], "", fail);
  finish({ ...location, account: founder.account }, true);
  finish({ ...location, confirmed_directory: founder.proof.directory }, true);
  const bad = structuredClone(location);
  bad.confirmed_directory.changes.at(-1).wire[0] ^= 1;
  finish(bad, true);
  const path = join(root, "guest", "network.request");
  const saved = JSON.parse(readFileSync(path));
  saved.packet.tip = "00".repeat(32);
  const original = readFileSync(path);
  writeFileSync(path, JSON.stringify(saved));
  peer("guest", pending, "", true);
  finish(location, true);
  writeFileSync(path, original);
  assert.ok(!existsSync(join(root, "guest", "network.json")));
  finish(location);
  finish(location, true);
  peer("guest", pending, "", true);
  peer("guest", ["check-recovery"], code);
  const view = json("guest", ["replacement-view"]);
  assert.equal(view.account, account);
  // The worker appends to the saved proof. Roster replay orders the
  // identical signed controls by ID, independent of delivery order.
  const changes = proof.directory.changes.toSorted((a, b) => Buffer.compare(Buffer.from(a.id), Buffer.from(b.id)));
  assert.deepEqual(view.proof.directory, { ...proof.directory, changes });
  assert.equal(Object.keys(json("guest", ["friends"]).network_members).length, 2);
});

test("a founder can invite a removed owner back only under a fresh linked revision", async t => {
  const { db, root, service, privateKey, login, open, file, json, peer, founder, tip, env, user, code, receipt } =
    await delegatedGuest(t);
  const invite = ["invite-link", service];
  const revision = ["admission-revision", service];
  const before = json("owner", invite);
  assert.deepEqual(before, { tip, removed: [] });
  const guest = peer("guest", revision);
  peer("guest", ["admission-revision", receipt.root], "", true);
  async function joinByLink(name, review, ...targets) {
    const digest = createHash("sha256").update(name).digest("hex");
    const packet = json("owner", [...invite, review.tip, digest, ...targets]);
    const grant = await open().registerInvitation(packet, login(), env);
    assert.equal(grant.digest, digest);
    const who = login(user);
    const offer = await open().discordAdmission(null, who, env, true, digest);
    const request = json(name, ["prepare-admission", service, file(offer)]);
    const { account, proof } = await open().discordAdmission(request, who, env, false, digest);
    peer(name, ["finish-admission", service, file({
      network_pin: proof.pin, confirmed_directory: proof.directory, account,
    })]);
    const merge = ["merge-replacement-view", file(proof)];
    const publish = () => peer("owner", merge);
    if (previous && name === "guest") checkDowngrade(join(root, "owner"), merge, publish);
    else publish();
    return account;
  }
  assert.equal(await joinByLink("guest", before), guest);
  await indexDirectory(db, { network: founder.network, account: guest, enrollment: receipt });
  const register = () => open().registration(founder, login(user), env);
  assert.equal(await register(), null);
  peer("owner", ["remove", "revision:" + guest]);
  const after = json("owner", invite);
  assert.deepEqual(after.removed.map(m => m.revision), [guest]);
  peer("owner", [...invite, tip, "11".repeat(32)], "", true);
  peer("owner", [...invite, after.tip, "11".repeat(32), guest, guest], "", true);
  const cut = json("owner", ["replacement-view"]);
  assert.ok(await open().advance(cut, cut.proof));
  const { admission } = await register();
  assert.deepEqual(admission, { network_pin: founder.proof.pin });
  const first = login(user);
  const challenge = await challengeRecovery(db, service, privateKey, first);
  const request = json("return", ["prepare-enrollment", service, file(challenge), "request",
    "127.0.0.1:4540", file(admission.network_pin)]);
  const fresh = await enrollRecovery(db, service, privateKey, first, request);
  assert.notEqual(fresh.link, receipt.link);
  const next = peer("return", ["recovery-code"]);
  json("return", ["finish-enrollment", service, file(fresh)], next);
  const returning = peer("return", revision);
  assert.notEqual(returning, guest);
  assert.equal(await joinByLink("return", after, guest, returning), returning);
  assert.deepEqual(json("owner", invite).removed, []);
  peer("return", ["check-recovery"], code, true);
  peer("return", ["check-recovery"], next);
  const directory = json("return", ["replacement-view"]).proof.directory;
  assert.equal(directory.changes.length, 3);
  assert.ok(directory.changes.some(c => c.action.Remove));
  assert.equal(Object.keys(json("return", ["friends"]).network_members).length, 2);
});

test("an enrolled root cannot add or revoke a writer through the offline commands", async t => {
  const { root, addLaptop, json, peer } = await fixture(t);
  const target = await addLaptop();
  const review = json("owner", ["devices"]);
  assert.equal(review.can_revoke, false);
  assert.equal(review.devices.length, 2);
  assert.ok(review.devices.every(device => !device.revocable));
  peer("owner", ["pair-offer"], "", true);
  assert.ok(!existsSync(join(root, "owner", "network.pair-offer")));
  for (const suffix of [[], [review.tip]]) peer("owner", ["revoke-device", target, ...suffix], "", true);
  assert.deepEqual(json("owner", ["devices"]), review);
});

test("a retired device's old prefix can only start an empty watch before linked confirmation", async t => {
  const { addLaptop, retire, json, file, peer, upload, uploadChallenge, confirm, read, watch, challenge,
    prepare, catchUp, apply } = await fixture(t);
  const endpoint = await addLaptop();
  const old = json("laptop", ["replacement-view"]);
  const { begin, status } = prepare("laptop", 1);
  const authorize = async () => json("laptop", ["replacement-upload", file(await uploadChallenge())]);
  const query = async () => json("laptop", ["replacement-status", file(await challenge())]);
  await retire(endpoint);
  const current = json("owner", ["replacement-view"]);
  assert.equal(await upload(old, current.proof, await authorize()), false);
  assert.equal(await upload(old, old.proof, await authorize()), true);
  assert.equal(await catchUp(old), null);
  assert.equal(await status(), null);
  const delta = { base: begin.request.tip, changes: [] };
  assert.equal(await confirm({ ...old, proof: delta }), false);
  assert.equal(await apply(begin, delta), null);
  const cancel = { kind: "cancel", request: begin.request, device: begin.request.device };
  assert.equal(await apply({ ...cancel, by: "signed_in_device" }, null), null);
  assert.equal(await apply({ ...cancel, by: "signed_in_device" }, old.proof), null);
  assert.equal(await apply({ ...cancel, by: "old_code" }, null, now, null), null);
  assert.equal(await catchUp(old), null);
  assert.equal(await upload(old, old.proof, await authorize()), false);
  assert.equal(await read(await query()), null);
  const stream = await watch(await query());
  const delivery = new Response(stream).text();
  assert.equal(await confirm(current), true);
  assert.deepEqual(await catchUp(old), current.proof);
  assert.equal(await apply(begin, old.proof), null);
  assert.deepEqual((await delivery).trim().split("\n").map(line => JSON.parse(line)),
    [{ latest: null, evidence: null }, { refresh: true }]);
  assert.equal(await watch(await query()), null);
  assert.equal(await upload(old, old.proof, await authorize()), false);
});

test("upload reservations require a separate one-use signature over the exact target tip", async t => {
  const { code, json, peer, offer, file, addLaptop, challenge, read, upload, uploadChallenge, advance, confirm, checks } = await fixture(t);
  const view = json("owner", ["replacement-view"]);
  const ticket = file(await uploadChallenge());
  peer("owner", ["replacement-status", ticket], "", true);
  peer("owner", ["replacement-upload", file(await challenge())], "", true);
  const old = json("unused", ["replacement-upload-code", ticket, ...offer()], code);
  const device = json("owner", ["replacement-upload", ticket]);
  assert.equal(await read(old), null);
  assert.equal(await read(device), null);
  const beforeFirst = checks();
  assert.equal(await upload(view, view.proof), false);
  assert.equal(await upload(view, view.proof, { ...device, challenge: old.signature }), false);
  assert.equal(checks(), beforeFirst);
  assert.equal(await upload(view, view.proof, { ...device, signature: old.signature }), false);
  assert.equal(await upload(view, view.proof, { ...device, tip: view.network }), false);
  assert.equal(await upload(view, view.proof), false);
  assert.equal(await upload(view, view.proof, device), true);
  assert.equal(await confirm(view), true);
  assert.equal(await upload(view, view.proof, device), false);
  assert.equal(await upload(view, view.proof, old), false);
  const freshCode = json("unused", ["replacement-upload-code", file(await uploadChallenge()), ...offer()], code);
  assert.equal(await upload(view, view.proof, { ...freshCode, tip: old.account }), false);
  assert.equal(await upload(view, view.proof, { ...freshCode, membership: old.account }), false);
  assert.equal(await upload(view, view.proof, freshCode, now + 300000), false);
  assert.equal(await upload(view, view.proof, freshCode), true);
  assert.equal(await upload(view, view.proof, freshCode), false);
  const laptop = await addLaptop();
  const paired = json("owner", ["replacement-view"]);
  async function authorize(name) {
    return json(name, ["replacement-upload", file(await uploadChallenge())]);
  }
  assert.equal(await upload(view, view.proof, await authorize("owner")), false);
  assert.equal(await upload(view, paired.proof, await authorize("laptop")), false);
  assert.equal(await upload(view, paired.proof, await authorize("owner")), true);
  assert.equal(await upload(view, paired.proof, await authorize("laptop")), true);
  // A reset retires the signup actor. The latest tip, not the signup
  // certificate, must fence both of the old signers before any work.
  const fresh = peer("new", ["recovery-code"]);
  json("new", ["recover", "127.0.0.1:4503", ...offer("laptop"), laptop], `${code}\n${fresh}`);
  const reset = json("new", ["replacement-view"]);
  const retired = await authorize("owner");
  const retiredCode = json("unused", ["replacement-upload-code", file(await uploadChallenge()), ...offer()], code);
  assert.equal(await advance(view, reset.proof), true);
  const before = checks();
  assert.equal(await upload(view, reset.proof, retired), false);
  assert.equal(await upload(view, reset.proof, retiredCode), false);
  assert.equal(checks(), before);
  assert.equal(await upload(view, reset.proof, await authorize("new")), true);
});

test("a code holder with an older offer can discover and cancel an unseen device's attempt", async t => {
  const { root, code, addLaptop, prepare, offer, file, json, peer, apply, challenge, read, watch } = await fixture(t);
  const stale = offer();
  await addLaptop();
  const { begin, proof, next } = prepare("laptop", 1);
  assert.equal((await apply(begin, proof())).row.phase, "pending");
  const ticket = await challenge();
  const args = ["replacement-status-code", file(ticket), ...stale];
  peer("unused", args, next, true);
  peer("unused", ["replacement-status-code", file({ ...ticket, issued: now + 1 }), ...stale], code, true);
  const query = json("unused", args, code);
  assert.equal(query.device, null);
  assert.equal(await watch(query), null);
  assert.equal(await read(query, now + 300000), null);
  assert.equal(await read(query, now - 1), null);
  assert.equal(await read({ ...query, device: begin.request.device }), null);
  assert.equal(await read({ ...query, challenge: await challenge() }), null);
  const replies = await Promise.all([read(query), read(query)]);
  assert.equal(replies.filter(Boolean).length, 1);
  const { latest, evidence } = replies.find(Boolean);
  assert.equal(latest.row.phase, "pending");
  assert.deepEqual(evidence.request, begin.request);
  assert.equal(await read(query), null);
  const cancel = json("unused", ["cancel-replacement-code", file(evidence), ...stale], code);
  assert.equal(await apply({ ...cancel, signature: query.signature }, null, now, null), null);
  assert.equal((await apply(cancel, null, now, null)).row.phase, "cancelled");
  assert.ok(!existsSync(join(root, "unused")));
});

test("a signed alert survives chat restart and a device can stop an unfamiliar initiator", async t => {
  const { root, code, addLaptop, prepare, file, peer, json, apply } = await fixture(t);
  const backup = join(root, "backup");
  cpSync(join(root, "owner"), backup, { recursive: true });
  async function chat() {
    // The initial snapshot can load command history asynchronously.
    // Closing stdin before the correlated reply asks the peer to exit.
    const client = openChat(t, backup);
    client.stdin.write('{"op":"snapshot","seq":7}\n');
    let row;
    do { row = await client.snapshot(); } while (row.seq !== 7);
    await client.close();
    return row.network_replacement;
  }
  const record = status => json("backup", ["record-replacement-notice", file(status)]);
  const reject = status => peer("backup", ["record-replacement-notice", file(status)], "", true);
  const saved = () => json("backup", ["replacement-alert"]);
  assert.equal(saved(), null);
  await addLaptop();
  const first = prepare("laptop", 1);
  assert.ok(await apply(first.begin, first.proof()));
  const pending = await first.status();
  const row = record(pending);
  assert.equal(row.known_initiator, false);
  assert.equal(row.this_device, false);
  assert.deepEqual(record(pending), row);
  assert.deepEqual(await chat(), row);
  reject({ latest: null, evidence: null });
  const forged = structuredClone(pending);
  forged.latest.row.phase = "cancelled";
  reject(forged);
  assert.deepEqual(saved(), row);
  const stop = ["stop-replacement", row.binding];
  const operation = json("backup", stop);
  assert.equal(await apply(operation, null, now, null), null);
  assert.equal(await apply(operation, { base: row.binding, changes: [] }), null);
  assert.equal((await apply(operation, null)).row.phase, "cancelled");
  assert.deepEqual(saved(), row); // a signed request is not a receipt
  const cancelled = await first.status();
  assert.equal(record(cancelled).phase, "cancelled");
  peer("backup", stop, "", true);
  reject(pending);
  const second = prepare("laptop", 2);
  assert.ok(await apply(second.begin, second.proof()));
  const next = record(await second.status());
  reject(cancelled);
  peer("backup", stop, "", true);
  const byCode = ["stop-replacement-code", next.binding];
  peer("backup", byCode, second.next, true);
  const cancel = json("backup", byCode, code);
  assert.equal((await apply(cancel, null, now, null)).row.phase, "cancelled");
  assert.deepEqual(await chat(), next);
  const path = join(backup, `network.replacement-notice-${row.authority}`);
  const altered = JSON.parse(readFileSync(path));
  altered.latest.row.phase = "cancelled";
  writeFileSync(path, JSON.stringify(altered));
  assert.deepEqual(await chat(), { phase: "unavailable" });
  peer("backup", ["replacement-alert"], "", true);
  writeFileSync(path, "damaged");
  assert.deepEqual(await chat(), { phase: "unavailable" });
  peer("backup", byCode, code, true);
  reject(pending);
  assert.equal(readFileSync(path, "utf8"), "damaged");
});

test("real signup and both wait periods; old code and a different signed-in device can cancel", async t => {
  const { root, code, addLaptop, file, prepare, peer, json, offer, apply, service } = await fixture(t);
  const first = prepare("owner", 1);
  const stale = first.proof();
  const review = (name, status, invalid = false) => {
    const args = ["replacement-notice", file(status)];
    return invalid ? peer(name, args, "", true) : json(name, args);
  };
  review("owner", { latest: null, evidence: null }, true);
  assert.equal((await apply(first.begin, stale)).row.eligible, now + 7 * day);
  assert.equal(await first.status(null), null);
  const started = await first.status();
  const pending = file(started.evidence);
  assert.deepEqual(review("owner", started), {
    ...started.latest.row, known_initiator: true, this_device: true,
  });
  await addLaptop();
  const plan = [join(root, "laptop"), "network", "replacement-plan"];
  run(LALIA_PEER, plan, "", true, { ...process.env, LALIA_RECOVERY_SERVICE: first.begin.request.signer });
  assert.deepEqual(JSON.parse(run(LALIA_PEER, plan, "", false, { ...process.env, LALIA_RECOVERY_SERVICE: service })),
    { attempt: 1, days: 14, prepared: false });
  assert.deepEqual(review("laptop", started), {
    ...started.latest.row, known_initiator: true, this_device: false,
  });
  const tampered = structuredClone(started);
  tampered.latest.row.eligible--;
  review("laptop", tampered, true);
  // Sign-in changes the current directory without changing the signed request.
  const approve = ["approve-replacement", "1", pending];
  peer("owner", approve, code, true);
  const finalize = json("owner", approve, first.next);
  assert.equal(await apply(finalize, first.proof(), now + 7 * day - 1), null);
  assert.equal(await apply(finalize, stale, now + 7 * day), null);
  const cancel = ["cancel-replacement-code", pending, ...offer()];
  peer("unused", cancel, first.next, true);
  const byCode = json("unused", cancel, code);
  assert.ok(!existsSync(join(root, "unused")));
  // The signing installation doesn't need to release its own directory
  // or retrieve the service's newer branch to cancel with the old code.
  assert.equal((await apply(byCode, stale, now, null)).row.phase, "cancelled");
  const cancelled = await first.status();
  assert.equal(review("laptop", cancelled).phase, "cancelled");
  assert.equal(await apply(finalize, first.proof(), now + 7 * day), null);

  const second = prepare("owner", 2);
  assert.equal((await apply(second.begin, second.proof())).row.phase, "pending");
  review("owner", { latest: cancelled.latest, evidence: await second.evidence() }, true);
  const other = json("laptop", ["cancel-replacement", file(await second.evidence())]);
  assert.notEqual(other.device, second.begin.request.device);
  assert.equal(await apply(other, second.proof(), now, null), null);
  assert.equal((await apply(other, second.proof())).row.phase, "cancelled");

  const third = prepare("laptop", 3);
  assert.equal((await apply(third.begin, third.proof())).row.eligible, now + 14 * day);
  const bundle = await third.evidence();
  const bad = structuredClone(bundle);
  bad.pending.row.eligible -= 7 * day;
  peer("laptop", ["approve-replacement", "3", file(bad)], third.next, true);
  const last = json("laptop", ["approve-replacement", "3", file(bundle)], third.next);
  assert.equal(await apply(last, third.proof(), now + 14 * day - 1), null);
  const complete = await apply(last, third.proof(), now + 14 * day);
  assert.equal(complete.row.phase, "finalized");
  const terminal = await third.status();
  const final = terminal.evidence;
  assert.equal(review("owner", terminal).phase, "finalized");
  assert.equal(json("laptop", ["record-replacement-notice", file(terminal)]).phase, "finalized");
  review("owner", { latest: final.pending, evidence: final }, true);
  review("owner", { latest: final.finalized, evidence: bundle }, true);
  assert.equal(final.finalized.signature, complete.signature);
  peer("owner", ["check-recovery"], code);
  peer("laptop", ["check-recovery"], third.next, true);
  const install = ["install-replacement", file(final)];
  peer("laptop", ["install-replacement", file(bundle)], third.next, true);
  peer("laptop", install, code, true);
  const forged = structuredClone(final);
  forged.finalized.signature = forged.pending.signature;
  peer("laptop", ["install-replacement", file(forged)], third.next, true);
  peer("laptop", ["check-recovery"], code);
  peer("laptop", install, third.next);
  peer("laptop", install, third.next);
  review("laptop", terminal, true); // previous authority
  assert.equal(json("laptop", ["replacement-alert"]), null);
  peer("laptop", ["check-recovery"], code, true);
  peer("laptop", ["check-recovery"], third.next);
  assert.ok(!existsSync(join(root, "laptop", "network.root")));
  assert.ok(!existsSync(join(root, "laptop", `network.replacement-${last.request.authority}-3`)));
  const fourth = prepare("laptop", 1);
  assert.equal(fourth.begin.request.authority, last.request.replacement);
  assert.equal((await apply(fourth.begin, fourth.proof(), now + 14 * day)).row.phase, "pending");
  assert.deepEqual(await third.evidence(), final);
});

test("another member withholding a directory update cannot block old-code cancellation", async t => {
  const context = await fixture(t);
  const { code, prepare, file, peer, json, apply, advance, offer, login } = context;
  const guestCode = await admitGuest(context, login());
  const { begin, next, proof, evidence } = prepare("owner", 1);
  const stale = proof();
  await apply(begin, stale);
  const pending = file(await evidence());
  const approve = json("owner", ["approve-replacement", "1", pending], next);
  await context.addLaptop("guest-laptop", guestCode, "guest");
  const updated = json("guest", ["replacement-view"]).proof;
  assert.equal(await advance(begin.request, updated), true);
  assert.deepEqual(proof(), stale);
  const cancel = json("unused", ["cancel-replacement-code", pending, ...offer()], code);
  assert.equal((await apply(cancel, stale, now, null)).row.phase, "cancelled");
  assert.equal(await apply(approve, { ...stale, ...updated }, now + 7 * day), null);
});

test("a withheld signed branch can be retrieved and merged without trusting the courier", async t => {
  const { addLaptop, prepare, file, peer, json, apply, advance, catchUp } = await fixture(t);
  await addLaptop();
  const { begin, next, proof, evidence } = prepare("laptop", 1);
  const before = proof();
  await apply(begin, before);
  const approve = json("laptop", ["approve-replacement", "1", file(await evidence())], next);
  advanceFounder(peer, json);
  const newer = proof("owner");
  assert.equal(await advance(begin.request, newer), true);
  assert.equal(await apply(approve, before, now + 14 * day), null);
  assert.equal(await catchUp(begin.request, null), null);
  const reply = await catchUp(begin.request);
  assert.deepEqual(reply, newer);
  for (const field of ["pin", "genesis", "payload", "signature"]) {
    const bad = structuredClone(reply);
    const change = bad.directory.changes.find(c => c.action.Control?.feature === "bridgeKey");
    assert.ok(change);
    if (field === "pin") bad.pin.genesis[0] ^= 1;
    if (field === "genesis") bad.directory.genesis[0] ^= 1;
    if (field === "payload") change.action.Control.payload[0] ^= 1;
    if (field === "signature") change.wire[change.wire.length - 1] ^= 1;
    peer("laptop", ["merge-replacement-view", file(bad)], "", true);
    assert.deepEqual(proof(), before);
  }
  peer("laptop", ["merge-replacement-view", file(reply)]);
  assert.equal((await apply(approve, proof(), now + 14 * day)).row.phase, "finalized");
});

test("a newly authenticated revocation fences finalization and stale roster retries", async t => {
  const { addLaptop, retire, prepare, file, peer, json, apply, advance, read, challenge, watch } = await fixture(t);
  const endpoint = await addLaptop();
  const { begin, proof, next, evidence } = prepare("laptop", 1);
  const before = proof();
  const cursor = file(json("laptop", ["replacement-view"]).cursor);
  const bad = structuredClone(before);
  bad.directory.genesis[0] ^= 1;
  assert.equal(await apply(begin, bad), null);
  assert.equal((await apply(begin, before)).row.phase, "pending");
  const pending = file(await evidence());
  const finalize = json("laptop", ["approve-replacement", "1", pending], next);
  const ticket = file(await challenge());
  const former = json("laptop", ["replacement-status", ticket]);
  const stop = json("laptop", ["cancel-replacement", pending]);
  const current = json("owner", ["replacement-status", ticket]);
  const subscriber = () => challenge().then(ticket => watch(json("laptop", ["replacement-status", file(ticket)])));
  const disconnected = await subscriber();
  await disconnected.cancel();
  const stream = await subscriber();
  const delivery = new Response(stream).text();
  await retire(endpoint);
  assert.equal(await advance(begin.request, bad), false);
  const delta = json("owner", ["replacement-delta", cursor]);
  assert.equal(delta.proof.base, begin.request.tip);
  assert.equal(delta.proof.changes.length, 1);
  assert.equal(delta.proof.directory, undefined);
  const changed = structuredClone(delta.proof);
  const wire = changed.changes[0].wire;
  wire[wire.length - 1] ^= 1;
  assert.equal(await advance(begin.request, changed), false);
  assert.equal(await advance(begin.request, { ...delta.proof, pin: before.pin }), false);
  assert.equal(await advance(begin.request, delta.proof), true);
  const rows = (await delivery).trim().split("\n").map(line => JSON.parse(line));
  assert.deepEqual(rows, [{ latest: rows[0].evidence.pending, evidence: JSON.parse(readFileSync(pending)) },
    { refresh: true }]);
  assert.equal(await watch(former), null);
  assert.equal(await apply(stop, null), null);
  assert.equal(await advance(begin.request, delta.proof), false); // stale base
  const empty = json("owner", ["replacement-delta", file(delta.cursor)]).proof;
  assert.deepEqual(empty.changes, []);
  assert.equal(await advance(begin.request, empty), true);
  peer("laptop", ["replacement-delta", file(delta.cursor)], "", true);
  assert.equal(await read(former), null);
  assert.deepEqual((await read(current)).evidence, JSON.parse(readFileSync(pending)));
  assert.equal(await advance(begin.request, before), false);
  assert.equal(await apply(finalize, before, now + 14 * day), null);
  assert.equal(await apply(finalize, proof("owner"), now + 14 * day), null);
  assert.equal(await apply(finalize, before, now + 14 * day), null);
  const retrieved = await evidence();
  assert.deepEqual(retrieved, JSON.parse(readFileSync(pending)));
  const byOwner = json("owner", ["cancel-replacement", file(retrieved)]);
  assert.equal((await apply(byOwner, proof("owner"))).row.phase, "cancelled");
});

test("a root-device replacement supports later rekeys and an independent offline recovery", async t => {
  const { root, code, addLaptop, retire, prepare, file, peer, json, apply, offer, endpoint: helper,
    challenge, read, advance } = await fixture(t);
  const first = prepare("owner", 1);
  assert.equal((await apply(first.begin, first.proof())).row.phase, "pending");
  const cursor = file(json("owner", ["replacement-view"]).cursor);
  const endpoint = await addLaptop();
  const prior = offer();
  async function readOld(at) {
    const ticket = file(await challenge(at));
    return read(json("unused", ["replacement-status-code", ticket, ...prior], code), at);
  }
  assert.equal((await readOld(now)).latest.row.phase, "pending");
  const finish = json("owner", ["approve-replacement", "1", file(await first.evidence())], first.next);
  const eligible = now + 7 * day;
  const delta = json("owner", ["replacement-delta", cursor, "1"]).proof;
  assert.equal(delta.changes.length, 1);
  assert.deepEqual(delta.frontier, first.proof().frontier);
  assert.equal((await apply(finish, delta, eligible)).row.phase, "finalized");
  // The service still knows only the original directory. The signed
  // finalization itself must close the old code's access to the receipt.
  assert.equal(await readOld(eligible), null);
  const originalRoot = readFileSync(join(root, "owner", "network.root"));
  const install = ["install-replacement", file(await first.evidence())];
  peer("owner", install, first.next);
  assert.equal(await advance(first.begin.request, json("owner", ["replacement-view"]).proof), true);
  assert.equal(await readOld(eligible), null);
  assert.equal((await first.status()).latest.row.phase, "finalized");
  assert.ok(originalRoot.equals(readFileSync(join(root, "owner", "network.root"))));
  peer("owner", ["check-recovery"], code, true);
  // The parallel sign-in was not in the replacement's signed past.
  // Sign in under the new authority before testing a subsequent cut.
  assert.ok(!json("owner", ["devices"]).devices.some(d => d.endpoint === endpoint));
  const fresh = peer("new", ["recovery-code"]);
  const recover = ["recover", "127.0.0.1:4503", ...offer(), helper];
  peer("new", recover, `${code}\n${fresh}`, true);
  json("new", recover, `${first.next}\n${fresh}`);
  peer("new", ["check-recovery"], fresh);
  peer("new", install, first.next, true);
  // On the independent service-managed branch, open the rekeyed backup
  // with the replacement code. A cut now requires service sign-in.
  await retire(await addLaptop("returning", first.next));
  peer("owner", ["check-recovery"], first.next);
  peer("other", ["recover", "127.0.0.1:4504", ...offer(), helper], `${first.next}\n${fresh}`, true);
  await addLaptop("other", first.next);
});

test("a withheld revocation and a replacement cannot select a winner by arrival order", async t => {
  const { addLaptop, retire, prepare, file, peer, json, apply, service } = await fixture(t);
  const endpoint = await addLaptop();
  const { begin, next, proof, evidence } = prepare("laptop", 1);
  await apply(begin, proof());
  const approve = json("laptop", ["approve-replacement", "1", file(await evidence())], next);
  // The coordinator and signed-in writer have not yet received this cut.
  await retire(endpoint);
  assert.equal((await apply(approve, proof(), now + 14 * day)).row.phase, "finalized");
  peer("laptop", ["install-replacement", file(await evidence())], next);
  const current = json("laptop", ["replacement-view"]).proof;
  const retired = proof("owner");
  const verify = (directory, authority) => certify({
    service, saved: [], proof: directory,
    operation: { kind: "cancel", by: "old_code", request: { ...begin.request, authority } },
  });
  const old = begin.request.authority;
  const fresh = begin.request.replacement;
  assert.equal(verify(current, fresh).certified.authority, fresh);
  assert.equal(verify(retired, old).certified.authority, old);
  const union = structuredClone(current);
  union.directory.changes.push(...retired.directory.changes);
  for (const authority of [old, fresh]) {
    const view = verify(union, authority);
    assert.equal(view.certified, null);
    union.directory.changes.reverse();
    assert.deepEqual(verify(union, authority), view);
  }
});

test("only a signed offline reset can supersede a pending request", async t => {
  const { code, endpoint, retire, prepare, file, peer, json, apply, offer, challenge, read, advance } = await fixture(t);
  const { begin, proof, next, evidence, status } = prepare("owner", 1);
  const before = proof();
  await apply(begin, before);
  const finalize = json("owner", ["approve-replacement", "1", file(await evidence())], next);
  const { network, account, authority } = begin.request;
  const recover = { kind: "recover", network, account, authority };
  assert.equal(await apply({ ...recover, old_code: true }, before, now, null), null);
  assert.equal(await apply(recover, before, now, null), null);
  const fresh = peer("new", ["recovery-code"]);
  const prior = offer();
  const readOld = async () => read(json("unused",
    ["replacement-status-code", file(await challenge()), ...prior], code), now);
  assert.equal((await readOld()).latest.row.phase, "pending");
  const reply = json("new", ["recover", "127.0.0.1:4503", ...prior, endpoint], `${code}\n${fresh}`);
  const after = proof("new");
  // The prior approval remains authentic. Its displaced code no longer
  // authorizes reads, even before a supersession notice is issued.
  assert.equal(await advance(begin.request, after), true);
  assert.equal((await status()).latest.row.phase, "pending");
  assert.equal(await readOld(), null);
  const result = await apply(recover, after, now, null);
  assert.equal(result.row.phase, "superseded");
  const superseded = await status();
  assert.deepEqual(superseded.latest, { row: result.row, signature: result.signature });
  assert.equal(json("owner", ["replacement-notice", file(superseded)]).phase, "superseded");
  assert.equal(result.row.successor, prepare("new", 1).begin.request.authority);
  assert.equal(await apply(finalize, before, now + 7 * day), null);
  assert.equal(await apply(finalize, after, now + 7 * day), null);

  // The explicitly retained signup device can read as a device under
  // the new code, until the replacement installation revokes it.
  peer("owner", ["accept-recovery", file(reply)]);
  const reader = async () => read(json("owner", ["replacement-status", file(await challenge())]));
  assert.deepEqual(await reader(), { latest: null, evidence: null });
  await retire(endpoint, "new");
  assert.equal(await advance(begin.request, proof("new")), true);
  assert.equal(await reader(), null);
  assert.deepEqual(await read(json("new", ["replacement-status", file(await challenge())])),
    { latest: null, evidence: null });
});
