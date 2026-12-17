import assert from "node:assert/strict";
import { generateKeyPairSync, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import { applyOperation, approvalEvidence } from "./recovery-coordinator.mjs";
import { binding, signNotice, verifyNotice } from "./recovery-proof.mjs";
import { RecoveryStore } from "./recovery-store.mjs";
import { recoveryStorage } from "./tests/recovery-storage.mjs";

const raw = hex => Buffer.from(hex, "hex");
const id = byte => Buffer.alloc(32, byte).toString("hex");
const now = 1800000000123;
const day = 86400000;

function key() {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  return {
    public: Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex"),
    sign: message => sign(null, message, privateKey).toString("hex"),
  };
}

const service = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
const pin = Buffer.from(await crypto.subtle.exportKey("raw", service.publicKey)).toString("hex");
const authority = key();
const initiator = key();
const root = key();
const replacement = key();
const other = key();
const scope = { network: id(1), account: id(2), authority: authority.public };
const paired = { ...scope, device: id(3), signer: initiator.public, tip: id(4), root: id(0) };
const request = { ...paired, replacement: replacement.public, recipient: id(5), wraps: id(6), attempt: 1 };
const current = { ...scope, device: id(7), signer: other.public, tip: id(8) };
const trusted = { certified: paired, now, fresh_discord_match: true };
const signedIn = { ...trusted, certified: current };
const oldCode = { certified: scope, now };

function open(storage, isCurrent = () => true) {
  return new RecoveryStore(storage,
    (row, pending) => signNotice(row, service.privateKey, pending), isCurrent);
}

test("the peer cancellation vectors work for the code, initiator and another device", async t => {
  const vectors = JSON.parse(readFileSync(new URL("../doc/vectors/recovery-service.json", import.meta.url)));
  const key = await crypto.subtle.importKey("pkcs8",
    raw("302e020100300506032b657004220420" + id(1)), "Ed25519", false, ["sign"]);
  for (const { request, pending, begin, cancel } of vectors.cases) {
    const { network, account, authority, device, signer, tip, root } = request;
    const certified = { network, account, authority, device, signer, tip, root };
    const actor = { certified, now: pending.row.started, fresh_discord_match: true };
    for (const who of ["old_code", "signed_in_device", "other"]) {
      const store = new RecoveryStore(recoveryStorage(t), row => signNotice(row, key), () => true);
      const notice = await applyOperation(store, vectors.service,
        { kind: "begin", request, signatures: begin }, actor);
      assert.equal(notice.signature, pending.signature);
      const old = who === "old_code";
      const different = who === "other";
      const operation = {
        kind: "cancel", request, by: old ? "old_code" : "signed_in_device",
        signature: different ? cancel.other.signature : cancel[who],
      };
      const facts = { ...actor, fresh_discord_match: !old };
      if (different) {
        facts.certified = { ...certified, device: cancel.other.device, signer: cancel.other.signer };
      }
      if (!old) operation.device = facts.certified.device;
      const result = await applyOperation(store, vectors.service, operation, facts);
      assert.equal(result.row.phase, "cancelled");
      assert.equal(result.row.by, operation.by);
    }
  }
});

async function approval(request, pending) {
  const kind = pending ? "finalize" : "begin";
  const message = Buffer.concat([
    Buffer.from(`lalia/recovery/${kind}\0`), raw(await binding(request)),
    pending ? raw(pending.signature) : Buffer.alloc(0),
  ]);
  const signatures = { device: initiator.sign(message), replacement: replacement.sign(message) };
  if (request.root !== id(0)) signatures.root = root.sign(message);
  return { kind, request, signatures };
}

function cancel(request, pending, key, device) {
  const message = Buffer.concat([
    Buffer.from("lalia/recovery/cancel\0"), raw(pending.row.binding), raw(pending.signature),
    device ? Buffer.concat([Buffer.of(1), raw(device)]) : Buffer.of(0),
  ]);
  const proof = { kind: "cancel", request, signature: key.sign(message) };
  return device ? { ...proof, by: "signed_in_device", device } : { ...proof, by: "old_code" };
}

for (const [certified, days] of [[paired, 14], [{ ...paired, root: root.public }, 7]]) {
  test(`a ${days}-day approval survives restart and requires fresh authenticated retries`, async t => {
    const storage = recoveryStorage(t);
    const actor = { ...trusted, certified };
    const target = { ...request, ...certified };
    const begin = await approval(target);
    const pending = await applyOperation(open(storage), pin, begin, actor);
    assert.equal(pending.row.eligible, now + days * day);
    const store = open(storage);
    const evidence = { request: target, begin: begin.signatures,
      pending: { row: pending.row, signature: pending.signature } };
    assert.deepEqual(await approvalEvidence(store, pin, target, certified), evidence);
    const finalize = await approval(target, pending);
    const due = { ...actor, now: pending.row.eligible };
    assert.equal(await applyOperation(store, pin, finalize, { ...due, now: due.now - 1 }), null);
    assert.equal(await applyOperation(store, pin, finalize, { ...due, fresh_discord_match: false }), null);
    const stale = { ...due, certified: { ...certified, tip: current.tip } };
    assert.equal(await applyOperation(store, pin, finalize, stale), null);
    assert.equal(await applyOperation(store, pin, { ...finalize, signatures: begin.signatures }, due), null);
    assert.equal(store.successor(scope), null);
    const result = await applyOperation(store, pin, finalize, due);
    assert.equal(result.row.phase, "finalized");
    assert.equal(store.successor(scope), replacement.public);
    const { row, signature } = result;
    store.acknowledge(pending.id);
    store.acknowledge(result.id);
    assert.deepEqual(await approvalEvidence(open(storage), pin, target, certified),
      { ...evidence, finalize: finalize.signatures, finalized: { row, signature } });
    assert.equal(await approvalEvidence(store, pin, target, { ...certified, signer: other.public }), null);
    assert.equal(await approvalEvidence(store, other.public, target, certified), null);
    for (const field of ["network", "account", "authority", "attempt"]) {
      const wrong = { ...target, [field]: field === "attempt" ? 2 : id(9) };
      assert.equal(await approvalEvidence(store, pin, wrong, certified), null);
    }
    await verifyNotice(target, { row, signature }, pin, pending.signature);
    for (const [operation, expected] of [[begin, pending], [finalize, result]]) {
      assert.deepEqual(await applyOperation(store, pin, operation, due), expected);
      assert.equal(await applyOperation(store, pin, operation, { ...due, fresh_discord_match: 1 }), null);
      assert.equal(await applyOperation(store, pin, { ...operation, signatures: {} }, due), null);
    }
    assert.equal(await applyOperation(store, pin, cancel(target, pending, authority),
      { ...oldCode, now: due.now }), null);
  });
}

test("approval evidence commits with the notice and damaged signatures cannot be replayed", async t => {
  const storage = recoveryStorage(t);
  const store = open(storage);
  const begin = await approval(request);
  await assert.rejects(applyOperation(store, other.public, begin, trusted), /Invalid recovery proof/);
  assert.equal(store.latest(scope), null);
  assert.equal(store.nextNotification(), null);
  storage.failCommit = true;
  await assert.rejects(applyOperation(store, pin, begin, trusted), /commit failed/);
  assert.equal(store.latest(scope), null);
  assert.deepEqual(storage.sql.exec("SELECT * FROM recovery_approvals").toArray(), []);
  storage.failCommit = false;
  const pending = await applyOperation(store, pin, begin, trusted);
  const finalize = await approval(request, pending);
  const result = await applyOperation(store, pin, finalize, { ...trusted, now: pending.row.eligible });
  storage.sql.exec("UPDATE recovery_approvals SET signatures = ? WHERE notice_id = ?",
    JSON.stringify(begin.signatures), result.id);
  assert.equal(await approvalEvidence(store, pin, request, paired), null);
  storage.sql.exec("DELETE FROM recovery_approvals WHERE notice_id = ?", result.id);
  await assert.rejects(approvalEvidence(store, pin, request, paired), /Missing recovery approval/);
});

test("only exact operations and independently certified facts can start a wait", async t => {
  const store = open(recoveryStorage(t));
  const begin = await approval(request);
  for (const body of [
    null, [], {}, { ...begin, kind: "recover" }, { ...begin, now }, { ...begin, by: "old_code" },
    { ...begin, fresh_discord_match: true }, { ...begin, certified: paired },
    { ...begin, request: { ...request, extra: true } },
    { ...begin, signatures: { ...begin.signatures, root: begin.signatures.device } },
    { ...begin, signatures: { ...begin.signatures, replacement: begin.signatures.device } },
    { ...begin, request: { ...request, wraps: id(9) } },
    { ...begin, kind: "finalize" },
  ]) assert.equal(await applyOperation(store, pin, body, trusted), null);
  for (const facts of [undefined, { ...trusted, now: "0" }, { ...trusted, fresh_discord_match: false },
    ...Object.keys(paired).map(field => ({ ...trusted, certified: { ...paired, [field]: id(9) } }))]) {
    assert.equal(await applyOperation(store, pin, begin, facts), null);
  }
  assert.equal(store.nextNotification(), null);
});

test("only the certified cancelling device can sign, even after an unrelated tip change", async t => {
  let active = paired;
  const store = open(recoveryStorage(t), event => event.device === active.device
    && event.signer === active.signer && (event.kind === "cancel" || event.request.tip === active.tip));
  const pending = await applyOperation(store, pin, await approval(request), trusted);
  active = current;
  const proof = cancel(request, pending, other, current.device);
  const { device, ...missing } = proof;
  for (const body of [
    missing, { ...proof, device: "ab" }, { ...proof, by: "old_code" }, { ...proof, by: "device" },
    { ...proof, signer: other.public }, { ...proof, pending: pending.signature },
    cancel(request, pending, initiator, device), cancel(request, pending, authority, device),
    { ...cancel(request, pending, other, id(9)), device },
    { ...proof, request: { ...request, tip: current.tip } },
  ]) assert.equal(await applyOperation(store, pin, body, signedIn), null);
  for (const field of ["network", "account", "authority", "device", "signer"]) {
    const certified = { ...current, [field]: id(9) };
    assert.equal(await applyOperation(store, pin, proof, { ...signedIn, certified }), null);
  }
  const stale = { ...signedIn, fresh_discord_match: false };
  assert.equal(await applyOperation(store, pin, proof, stale), null);
  assert.deepEqual(store.latest(scope), pending);
  const result = await applyOperation(store, pin, proof, signedIn);
  assert.equal(result.row.phase, "cancelled");
  assert.equal(result.row.by, "signed_in_device");
  assert.equal(result.row.device, request.device);
  assert.equal(await applyOperation(store, pin, proof, stale), null);
  assert.deepEqual(await applyOperation(store, pin, proof, signedIn), result);
});

test("old-code cancellation needs no Discord but targets exactly one signed pending attempt", async t => {
  const store = open(recoveryStorage(t));
  const pending = await applyOperation(store, pin, await approval(request), trusted);
  const proof = cancel(request, pending, authority);
  for (const body of [
    { ...proof, device: request.device }, cancel(request, pending, replacement),
    cancel(request, { ...pending, signature: proof.signature }, authority),
    cancel(request, { ...pending, row: { ...pending.row, binding: id(9) } }, authority),
    { ...proof, request: { ...request, wraps: id(9) } },
    { ...proof, request: { ...request, attempt: 2 } },
  ]) assert.equal(await applyOperation(store, pin, body, oldCode), null);
  assert.equal(await applyOperation(store, pin, proof, { ...oldCode, certified: {} }), null);
  assert.deepEqual(store.latest(scope), pending);
  const result = await applyOperation(store, pin, proof, oldCode);
  assert.equal(result.row.by, "old_code");
  assert.deepEqual(await applyOperation(store, pin, proof, oldCode), result);
  const next = { ...request, attempt: 2 };
  const second = await applyOperation(store, pin, await approval(next), trusted);
  assert.equal(await applyOperation(store, pin, proof, oldCode), null);
  assert.equal(await applyOperation(store, pin, { ...proof, request: next }, oldCode), null);
  assert.deepEqual(store.latest(scope), second);
});

test("even valid client proofs cannot substitute a pending signature or its service pin", async t => {
  const store = open(recoveryStorage(t));
  const begin = await approval(request);
  const pending = await applyOperation(store, pin, begin, trusted);
  const due = { ...trusted, now: pending.row.eligible };
  const otherPending = await applyOperation(open(recoveryStorage(t)), pin, begin, { ...trusted, now: now + 1 });
  assert.equal(await applyOperation(store, pin, await approval(request, otherPending), due), null);
  for (const [body, facts] of [
    [begin, trusted], [await approval(request, pending), due], [cancel(request, pending, authority), oldCode],
  ]) assert.equal(await applyOperation(store, other.public, body, facts), null);
  assert.deepEqual(store.latest(scope), pending);
});

test("revoking the cancelling signer during signing prevents commit", async t => {
  const storage = recoveryStorage(t);
  const pending = await applyOperation(open(storage), pin, await approval(request), trusted);
  const body = cancel({ ...request }, pending, other, current.device);
  const facts = { ...signedIn, certified: { ...current } };
  let active = current;
  const store = new RecoveryStore(storage, async row => {
    const signature = await signNotice(row, service.privateKey);
    active = { ...current, signer: initiator.public };
    facts.certified.signer = active.signer;
    body.request.tip = active.tip;
    return signature;
  }, event => {
    assert.deepEqual(event.request, request);
    assert.equal(event.device, active.device);
    return event.signer === active.signer;
  });
  assert.equal(await applyOperation(store, pin, body, facts), null);
  assert.equal(active.signer, initiator.public);
  assert.deepEqual(store.latest(scope), pending);
});
